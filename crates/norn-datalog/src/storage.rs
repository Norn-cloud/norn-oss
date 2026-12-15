//! Dense `u32` value interning, packed stride-arity relations, and O(1)/O(log N) indexes.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::program::{BudgetResource, SurfaceError, SurfaceResult, SurfaceValue};

/// Deterministic dense `u32` interner for [`SurfaceValue`].
#[derive(Debug, Clone, Default)]
pub struct ValueInterner {
    ints: BTreeMap<i64, u32>,
    strings: BTreeMap<Arc<str>, u32>,
    values: Vec<SurfaceValue>,
}

impl ValueInterner {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ints: BTreeMap::new(),
            strings: BTreeMap::new(),
            values: Vec::new(),
        }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.values.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    #[must_use]
    pub fn get(&self, id: u32) -> Option<&SurfaceValue> {
        usize::try_from(id)
            .ok()
            .and_then(|idx| self.values.get(idx))
    }

    #[must_use]
    pub fn lookup(&self, value: &SurfaceValue) -> Option<u32> {
        match value {
            SurfaceValue::Integer(n) => self.ints.get(n).copied(),
            SurfaceValue::String(text) => self.strings.get(text.as_ref()).copied(),
        }
    }

    pub fn intern_i64(&mut self, value: i64) -> SurfaceResult<u32> {
        if let Some(&id) = self.ints.get(&value) {
            return Ok(id);
        }
        let id = self.next_id()?;
        self.ints.insert(value, id);
        self.values.push(SurfaceValue::Integer(value));
        Ok(id)
    }

    pub fn intern_str(&mut self, value: &str) -> SurfaceResult<u32> {
        if let Some(&id) = self.strings.get(value) {
            return Ok(id);
        }
        let id = self.next_id()?;
        let arc: Arc<str> = Arc::from(value);
        self.strings.insert(Arc::clone(&arc), id);
        self.values.push(SurfaceValue::String(arc));
        Ok(id)
    }

    pub fn intern_arc_str(&mut self, value: Arc<str>) -> SurfaceResult<u32> {
        if let Some(&id) = self.strings.get(value.as_ref()) {
            return Ok(id);
        }
        let id = self.next_id()?;
        self.strings.insert(Arc::clone(&value), id);
        self.values.push(SurfaceValue::String(value));
        Ok(id)
    }

    pub fn intern(&mut self, value: SurfaceValue) -> SurfaceResult<u32> {
        match value {
            SurfaceValue::Integer(n) => self.intern_i64(n),
            SurfaceValue::String(text) => self.intern_arc_str(text),
        }
    }

    pub fn intern_ref(&mut self, value: &SurfaceValue) -> SurfaceResult<u32> {
        match value {
            SurfaceValue::Integer(n) => self.intern_i64(*n),
            SurfaceValue::String(text) => self.intern_arc_str(Arc::clone(text)),
        }
    }

    fn next_id(&self) -> SurfaceResult<u32> {
        u32::try_from(self.values.len()).map_err(|_overflow| SurfaceError::BudgetExhausted {
            resource: BudgetResource::InputFacts,
            limit: usize::try_from(u32::MAX).unwrap_or(usize::MAX),
        })
    }
}

/// Contiguous, lexicographically sorted, deduplicated stride-arity table of dense `u32` IDs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackedRelation {
    arity: usize,
    row_count: usize,
    data: Vec<u32>,
}

impl PackedRelation {
    #[must_use]
    pub const fn empty(arity: usize) -> Self {
        Self {
            arity,
            row_count: 0,
            data: Vec::new(),
        }
    }

    #[must_use]
    pub const fn arity(&self) -> usize {
        self.arity
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.row_count
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.row_count == 0
    }

    #[must_use]
    pub fn row(&self, index: usize) -> Option<&[u32]> {
        if index >= self.row_count {
            return None;
        }
        if self.arity == 0 {
            return Some(&[]);
        }
        let start = index.checked_mul(self.arity)?;
        let end = start.checked_add(self.arity)?;
        self.data.get(start..end)
    }

    /// Build a sorted, deduplicated packed relation from flat stride-`arity` data.
    #[must_use]
    pub fn from_unsorted(arity: usize, mut raw: Vec<u32>, unit_count: usize) -> Self {
        if arity == 0 {
            return Self {
                arity: 0,
                row_count: usize::from(unit_count > 0),
                data: Vec::new(),
            };
        }
        let row_count = raw.len().checked_div(arity).unwrap_or(0);
        if row_count == 0 {
            return Self::empty(arity);
        }
        match arity {
            1 => {
                raw.sort_unstable();
                raw.dedup();
                let count = raw.len();
                Self {
                    arity: 1,
                    row_count: count,
                    data: raw,
                }
            }
            2 => sort_dedup_arity2(&raw, row_count),
            3 => sort_dedup_arity3(&raw, row_count),
            _ => sort_dedup_generic(arity, &raw, row_count),
        }
    }

    /// Binary-search membership check with zero heap allocations.
    #[must_use]
    pub fn contains_row(&self, target: &[u32]) -> bool {
        if target.len() != self.arity {
            return false;
        }
        if self.arity == 0 {
            return self.row_count > 0;
        }
        let mut lo = 0_usize;
        let mut hi = self.row_count;
        while lo < hi {
            let mid = lo.saturating_add(hi.saturating_sub(lo).checked_div(2).unwrap_or(0));
            let Some(row) = self.row(mid) else {
                return false;
            };
            match row.cmp(target) {
                Ordering::Equal => return true,
                Ordering::Less => lo = mid.saturating_add(1),
                Ordering::Greater => hi = mid,
            }
        }
        false
    }

    /// Merge unsorted staged tuples into `self`, returning strictly the newly inserted `delta`.
    /// Fast-paths empty-delta rounds in `O(|incoming| log |self|)` without copying `self`.
    #[must_use]
    #[allow(
        clippy::too_many_lines,
        reason = "in-place sorted two-pointer merge with zero-copy small-delta fast path"
    )]
    pub fn merge_staged(&mut self, staged_raw: Vec<u32>, staged_units: usize) -> Self {
        let incoming = Self::from_unsorted(self.arity, staged_raw, staged_units);
        if incoming.is_empty() {
            return Self::empty(self.arity);
        }
        if self.is_empty() {
            *self = incoming.clone();
            return incoming;
        }
        if self.arity == 0 {
            return Self::empty(0);
        }

        let arity = self.arity;
        // When incoming is small relative to `self`, filter out duplicates via binary search
        // first so zero-delta rounds avoid allocating/copying `self.data`.
        if incoming.row_count.saturating_mul(8) < self.row_count {
            let mut delta_data = Vec::new();
            let mut delta_rows = 0_usize;
            for j in 0..incoming.row_count {
                if let Some(right) = incoming.row(j)
                    && !self.contains_row(right)
                {
                    delta_data.extend_from_slice(right);
                    delta_rows = delta_rows.saturating_add(1);
                }
            }
            if delta_rows == 0 {
                return Self::empty(arity);
            }
            let delta = Self {
                arity,
                row_count: delta_rows,
                data: delta_data,
            };
            let mut merged_data =
                Vec::with_capacity(self.data.len().saturating_add(delta.data.len()));
            let mut i = 0_usize;
            let mut j = 0_usize;
            while i < self.row_count && j < delta.row_count {
                let (Some(left), Some(right)) = (self.row(i), delta.row(j)) else {
                    break;
                };
                if left < right {
                    merged_data.extend_from_slice(left);
                    i = i.saturating_add(1);
                } else {
                    merged_data.extend_from_slice(right);
                    j = j.saturating_add(1);
                }
            }
            if let Some(tail) = self.data.get(i.saturating_mul(arity)..) {
                merged_data.extend_from_slice(tail);
            }
            if let Some(tail) = delta.data.get(j.saturating_mul(arity)..) {
                merged_data.extend_from_slice(tail);
            }
            self.data = merged_data;
            self.row_count = self.row_count.saturating_add(delta_rows);
            return delta;
        }

        let mut merged_data =
            Vec::with_capacity(self.data.len().saturating_add(incoming.data.len()));
        let mut delta_data = Vec::with_capacity(incoming.data.len());
        let mut merged_rows = 0_usize;
        let mut delta_rows = 0_usize;
        let mut i = 0_usize;
        let mut j = 0_usize;

        while i < self.row_count && j < incoming.row_count {
            let (Some(left), Some(right)) = (self.row(i), incoming.row(j)) else {
                break;
            };
            match left.cmp(right) {
                Ordering::Less => {
                    merged_data.extend_from_slice(left);
                    merged_rows = merged_rows.saturating_add(1);
                    i = i.saturating_add(1);
                }
                Ordering::Equal => {
                    merged_data.extend_from_slice(left);
                    merged_rows = merged_rows.saturating_add(1);
                    i = i.saturating_add(1);
                    j = j.saturating_add(1);
                }
                Ordering::Greater => {
                    merged_data.extend_from_slice(right);
                    delta_data.extend_from_slice(right);
                    merged_rows = merged_rows.saturating_add(1);
                    delta_rows = delta_rows.saturating_add(1);
                    j = j.saturating_add(1);
                }
            }
        }
        if let Some(tail) = self.data.get(i.saturating_mul(arity)..) {
            merged_data.extend_from_slice(tail);
            merged_rows = merged_rows.saturating_add(self.row_count.saturating_sub(i));
        }
        if let Some(tail) = incoming.data.get(j.saturating_mul(arity)..) {
            merged_data.extend_from_slice(tail);
            delta_data.extend_from_slice(tail);
            let rem = incoming.row_count.saturating_sub(j);
            merged_rows = merged_rows.saturating_add(rem);
            delta_rows = delta_rows.saturating_add(rem);
        }

        if delta_rows > 0 {
            self.data = merged_data;
            self.row_count = merged_rows;
        }
        Self {
            arity,
            row_count: delta_rows,
            data: delta_data,
        }
    }
}

fn sort_dedup_arity2(raw: &[u32], _row_count: usize) -> PackedRelation {
    let mut pairs = raw.as_chunks::<2>().0.to_vec();
    pairs.sort_unstable();
    pairs.dedup();
    let count = pairs.len();
    let mut data = Vec::with_capacity(count.saturating_mul(2));
    for [a, b] in pairs {
        data.push(a);
        data.push(b);
    }
    PackedRelation {
        arity: 2,
        row_count: count,
        data,
    }
}

fn sort_dedup_arity3(raw: &[u32], _row_count: usize) -> PackedRelation {
    let mut triples = raw.as_chunks::<3>().0.to_vec();
    triples.sort_unstable();
    triples.dedup();
    let count = triples.len();
    let mut data = Vec::with_capacity(count.saturating_mul(3));
    for [a, b, c] in triples {
        data.push(a);
        data.push(b);
        data.push(c);
    }
    PackedRelation {
        arity: 3,
        row_count: count,
        data,
    }
}

fn sort_dedup_generic(arity: usize, raw: &[u32], row_count: usize) -> PackedRelation {
    let slice_of = |idx: usize| -> &[u32] {
        idx.checked_mul(arity)
            .and_then(|start| start.checked_add(arity).and_then(|end| raw.get(start..end)))
            .unwrap_or(&[])
    };
    let mut order: Vec<usize> = (0..row_count).collect();
    order.sort_unstable_by(|&a, &b| slice_of(a).cmp(slice_of(b)));

    let mut data = Vec::with_capacity(raw.len());
    let mut count = 0_usize;
    let mut prev: Option<&[u32]> = None;
    for idx in order {
        let row = slice_of(idx);
        if prev != Some(row) {
            data.extend_from_slice(row);
            count = count.saturating_add(1);
            prev = Some(row);
        }
    }
    PackedRelation {
        arity,
        row_count: count,
        data,
    }
}

/// O(1) bitset for arity-1 relation membership checks, with incremental updates.
#[derive(Debug, Clone, Default)]
pub(crate) struct UnaryBitset {
    words: Vec<u64>,
}

impl UnaryBitset {
    pub(crate) fn from_relation(relation: &PackedRelation, universe: usize) -> Option<Self> {
        // Avoid allocating huge bitsets when a tiny unary relation lives inside a massive universe.
        if universe > 4096 && universe > relation.len().saturating_mul(64) {
            return None;
        }
        let word_count = universe.div_ceil(64);
        let mut bitset = Self {
            words: vec![0_u64; word_count],
        };
        bitset.insert_relation(relation);
        Some(bitset)
    }

    pub(crate) fn insert_relation(&mut self, relation: &PackedRelation) {
        if relation.arity() != 1 {
            return;
        }
        for &id in &relation.data {
            if let Ok(idx) = usize::try_from(id) {
                let word_idx = idx >> 6;
                if word_idx >= self.words.len() {
                    self.words.resize(word_idx.saturating_add(1), 0);
                }
                let bit = u32::try_from(idx & 63).unwrap_or(0);
                if let Some(word) = self.words.get_mut(word_idx) {
                    *word |= 1_u64.wrapping_shl(bit);
                }
            }
        }
    }

    pub(crate) fn contains_id(&self, id: u32) -> bool {
        let Ok(idx) = usize::try_from(id) else {
            return false;
        };
        let word_idx = idx >> 6;
        let bit = u32::try_from(idx & 63).unwrap_or(0);
        self.words
            .get(word_idx)
            .is_some_and(|word| (word & 1_u64.wrapping_shl(bit)) != 0)
    }
}

/// Adaptive single-column index: dense `O(1)` CSR when key density is high,
/// sparse sorted `(keys, offsets, row_ids)` (`O(|R|)` memory) when universe >> rows.
#[derive(Debug, Clone, Default)]
pub(crate) enum SingleColCsr {
    #[default]
    Empty,
    Dense {
        offsets: Vec<u32>,
        row_ids: Vec<u32>,
    },
    Sparse {
        keys: Vec<u32>,
        offsets: Vec<u32>,
        row_ids: Vec<u32>,
    },
}

impl SingleColCsr {
    pub(crate) fn build(relation: &PackedRelation, column: usize, universe: usize) -> Self {
        let num_rows = relation.len();
        if num_rows == 0 || column >= relation.arity() || universe == 0 {
            return Self::Empty;
        }
        // Use O(1) dense CSR only when universe is small relative to relation size;
        // otherwise build O(|R|) sparse directory so memory never scales with global universe U.
        if universe <= num_rows.saturating_mul(4).max(256) {
            let mut counts = vec![0_u32; universe];
            for row_idx in 0..num_rows {
                if let Some(id) = relation.row(row_idx).and_then(|r| r.get(column)).copied()
                    && let Ok(key) = usize::try_from(id)
                    && let Some(count) = counts.get_mut(key)
                {
                    *count = count.saturating_add(1);
                }
            }
            let mut offsets = Vec::with_capacity(universe.saturating_add(1));
            let mut running = 0_u32;
            offsets.push(0);
            for count in counts {
                running = running.saturating_add(count);
                offsets.push(running);
            }
            let mut cursors = offsets.clone();
            let total = usize::try_from(running).unwrap_or(0);
            let mut row_ids = vec![0_u32; total];
            for row_idx in 0..num_rows {
                if let Some(id) = relation.row(row_idx).and_then(|r| r.get(column)).copied()
                    && let Ok(key) = usize::try_from(id)
                    && let Some(cursor) = cursors.get_mut(key)
                    && let Ok(pos) = usize::try_from(*cursor)
                    && let Some(slot) = row_ids.get_mut(pos)
                    && let Ok(packed_idx) = u32::try_from(row_idx)
                {
                    *slot = packed_idx;
                    *cursor = cursor.saturating_add(1);
                }
            }
            Self::Dense { offsets, row_ids }
        } else {
            let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(num_rows);
            for row_idx in 0..num_rows {
                if let Some(id) = relation.row(row_idx).and_then(|r| r.get(column)).copied()
                    && let Ok(packed_idx) = u32::try_from(row_idx)
                {
                    pairs.push((id, packed_idx));
                }
            }
            pairs.sort_unstable();
            let mut keys = Vec::new();
            let mut offsets = Vec::new();
            let mut row_ids = Vec::with_capacity(pairs.len());
            for (key, row_idx) in pairs {
                if keys.last().copied() != Some(key) {
                    keys.push(key);
                    offsets.push(u32::try_from(row_ids.len()).unwrap_or(u32::MAX));
                }
                row_ids.push(row_idx);
            }
            offsets.push(u32::try_from(row_ids.len()).unwrap_or(u32::MAX));
            Self::Sparse {
                keys,
                offsets,
                row_ids,
            }
        }
    }

    pub(crate) fn lookup(&self, id: u32) -> &[u32] {
        match self {
            Self::Empty => &[],
            Self::Dense { offsets, row_ids } => {
                let Ok(key) = usize::try_from(id) else {
                    return &[];
                };
                let (Some(&start), Some(&end)) = (
                    offsets.get(key),
                    offsets.get(key.saturating_add(1)),
                ) else {
                    return &[];
                };
                let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
                    return &[];
                };
                row_ids.get(start..end).unwrap_or(&[])
            }
            Self::Sparse {
                keys,
                offsets,
                row_ids,
            } => {
                let Ok(pos) = keys.binary_search(&id) else {
                    return &[];
                };
                let (Some(&start), Some(&end)) = (
                    offsets.get(pos),
                    offsets.get(pos.saturating_add(1)),
                ) else {
                    return &[];
                };
                let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
                    return &[];
                };
                row_ids.get(start..end).unwrap_or(&[])
            }
        }
    }

    /// Return all distinct sorted keys present in this index (used by Leapfrog Triejoin).
    pub(crate) fn distinct_keys(&self) -> Vec<u32> {
        match self {
            Self::Empty => Vec::new(),
            Self::Sparse { keys, .. } => keys.clone(),
            Self::Dense { offsets, .. } => {
                let mut out = Vec::new();
                for (key, pair) in offsets.windows(2).enumerate() {
                    if let [start, end] = pair
                        && start < end
                        && let Ok(k) = u32::try_from(key)
                    {
                        out.push(k);
                    }
                }
                out
            }
        }
    }
}

/// O(log N) sorted multi-column index storing `[key_0, ..., key_{k-1}, row_idx]` per row.
#[derive(Debug, Clone, Default)]
pub(crate) struct MultiColIndex {
    key_len: usize,
    stride: usize,
    row_count: usize,
    entries: Vec<u32>,
}

impl MultiColIndex {
    pub(crate) fn build(relation: &PackedRelation, key_cols: &[usize]) -> Self {
        let num_rows = relation.len();
        let key_len = key_cols.len();
        let stride = key_len.saturating_add(1);
        if num_rows == 0 || key_len == 0 {
            return Self::default();
        }
        let mut raw = Vec::with_capacity(num_rows.saturating_mul(stride));
        for row_idx in 0..num_rows {
            let Some(row) = relation.row(row_idx) else {
                continue;
            };
            let Ok(packed_idx) = u32::try_from(row_idx) else {
                continue;
            };
            for &col in key_cols {
                raw.push(row.get(col).copied().unwrap_or(0));
            }
            raw.push(packed_idx);
        }
        let count = raw.len().checked_div(stride).unwrap_or(0);
        let entries = sort_index_entries(&raw, stride, key_len, count);
        Self {
            key_len,
            stride,
            row_count: count,
            entries,
        }
    }

    fn key_at(&self, index: usize) -> &[u32] {
        index
            .checked_mul(self.stride)
            .and_then(|start| {
                start
                    .checked_add(self.key_len)
                    .and_then(|end| self.entries.get(start..end))
            })
            .unwrap_or(&[])
    }

    pub(crate) fn row_id_at(&self, index: usize) -> Option<usize> {
        let pos = index
            .checked_mul(self.stride)
            .and_then(|start| start.checked_add(self.key_len))?;
        self.entries
            .get(pos)
            .copied()
            .and_then(|id| usize::try_from(id).ok())
    }

    /// Return the index range `[lo, hi)` of entries matching `key`.
    pub(crate) fn lookup_range(&self, key: &[u32]) -> std::ops::Range<usize> {
        if key.len() != self.key_len || self.row_count == 0 {
            return 0..0;
        }
        let lo = self.lower_bound(key);
        let hi = self.upper_bound(key);
        lo..hi
    }

    fn lower_bound(&self, key: &[u32]) -> usize {
        let mut lo = 0_usize;
        let mut hi = self.row_count;
        while lo < hi {
            let mid = lo.saturating_add(hi.saturating_sub(lo).checked_div(2).unwrap_or(0));
            if self.key_at(mid) < key {
                lo = mid.saturating_add(1);
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn upper_bound(&self, key: &[u32]) -> usize {
        let mut lo = 0_usize;
        let mut hi = self.row_count;
        while lo < hi {
            let mid = lo.saturating_add(hi.saturating_sub(lo).checked_div(2).unwrap_or(0));
            if self.key_at(mid) <= key {
                lo = mid.saturating_add(1);
            } else {
                hi = mid;
            }
        }
        lo
    }
}

fn sort_index_entries(raw: &[u32], stride: usize, key_len: usize, count: usize) -> Vec<u32> {
    let key_of = |idx: usize| -> &[u32] {
        idx.checked_mul(stride)
            .and_then(|start| {
                start
                    .checked_add(key_len)
                    .and_then(|end| raw.get(start..end))
            })
            .unwrap_or(&[])
    };
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_unstable_by(|&a, &b| key_of(a).cmp(key_of(b)).then_with(|| a.cmp(&b)));
    let mut out = Vec::with_capacity(raw.len());
    for idx in order {
        if let Some(start) = idx.checked_mul(stride)
            && let Some(end) = start.checked_add(stride)
            && let Some(slice) = raw.get(start..end)
        {
            out.extend_from_slice(slice);
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
struct RawRelation {
    arity: usize,
    row_count: usize,
    data: Vec<u32>,
}

/// Pre-interned, packed in-memory fact store suitable for repeated law or query evaluation.
#[derive(Debug, Clone, Default)]
pub struct InMemoryStorage {
    interner: ValueInterner,
    relations: BTreeMap<String, RawRelation>,
    overflowed: bool,
}

impl InMemoryStorage {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            interner: ValueInterner::new(),
            relations: BTreeMap::new(),
            overflowed: false,
        }
    }

    /// Construct a store from `(predicate, tuples)` pairs.
    #[must_use]
    pub fn from_facts(facts: impl IntoIterator<Item = (String, Vec<Vec<SurfaceValue>>)>) -> Self {
        let mut storage = Self::new();
        for (predicate, tuples) in facts {
            for tuple in tuples {
                storage.insert(&predicate, tuple);
            }
        }
        storage
    }

    /// Insert one owned tuple into `predicate`, interning values densely on insert.
    pub fn insert(&mut self, predicate: &str, tuple: Vec<SurfaceValue>) {
        let arity = tuple.len();
        let entry = self
            .relations
            .entry(predicate.to_owned())
            .or_insert_with(|| RawRelation {
                arity,
                row_count: 0,
                data: Vec::new(),
            });
        for value in tuple {
            if let Ok(id) = self.interner.intern(value) {
                entry.data.push(id);
            } else {
                self.overflowed = true;
                return;
            }
        }
        entry.row_count = entry.row_count.saturating_add(1);
    }

    /// Insert one borrowed tuple slice into `predicate`.
    pub fn insert_row(&mut self, predicate: &str, tuple: &[SurfaceValue]) {
        let arity = tuple.len();
        let entry = self
            .relations
            .entry(predicate.to_owned())
            .or_insert_with(|| RawRelation {
                arity,
                row_count: 0,
                data: Vec::new(),
            });
        for value in tuple {
            if let Ok(id) = self.interner.intern_ref(value) {
                entry.data.push(id);
            } else {
                self.overflowed = true;
                return;
            }
        }
        entry.row_count = entry.row_count.saturating_add(1);
    }

    /// Every predicate name currently stored.
    pub fn predicates(&self) -> impl Iterator<Item = &str> {
        self.relations.keys().map(String::as_str)
    }

    /// Total number of inserted facts across all predicates (before deduplication).
    #[must_use]
    pub fn total_facts(&self) -> usize {
        self.relations
            .values()
            .fold(0_usize, |acc, rel| acc.saturating_add(rel.row_count))
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.total_facts() == 0
    }

    pub(crate) const fn is_overflowed(&self) -> bool {
        self.overflowed
    }

    pub(crate) const fn interner(&self) -> &ValueInterner {
        &self.interner
    }

    pub(crate) fn pack_relation(&self, predicate: &str) -> Option<PackedRelation> {
        let raw = self.relations.get(predicate)?;
        Some(PackedRelation::from_unsorted(
            raw.arity,
            raw.data.clone(),
            raw.row_count,
        ))
    }

    pub(crate) fn relation_row_count(&self, predicate: &str) -> usize {
        self.relations.get(predicate).map_or(0, |r| r.row_count)
    }
}

/// Zero-per-tuple-`Vec` builder for densely interned [`NumberedFacts`].
#[derive(Debug, Clone, Default)]
pub struct NumberedFactsBuilder {
    interner: ValueInterner,
    relations: BTreeMap<String, RawRelation>,
}

impl NumberedFactsBuilder {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            interner: ValueInterner::new(),
            relations: BTreeMap::new(),
        }
    }

    pub fn intern_str(&mut self, text: &str) -> SurfaceResult<u32> {
        self.interner.intern_str(text)
    }

    pub fn intern_i64(&mut self, value: i64) -> SurfaceResult<u32> {
        self.interner.intern_i64(value)
    }

    pub fn intern_value(&mut self, value: SurfaceValue) -> SurfaceResult<u32> {
        self.interner.intern(value)
    }

    #[must_use]
    pub const fn interner(&self) -> &ValueInterner {
        &self.interner
    }

    /// Push a pre-interned row of dense `u32` IDs directly into `predicate`.
    pub fn push_ids(&mut self, predicate: &str, row: &[u32]) -> SurfaceResult<()> {
        let entry = self
            .relations
            .entry(predicate.to_owned())
            .or_insert_with(|| RawRelation {
                arity: row.len(),
                row_count: 0,
                data: Vec::new(),
            });
        if entry.arity != row.len() {
            return Err(SurfaceError::ArityMismatch {
                predicate: predicate.to_owned(),
                expected: entry.arity,
                found: row.len(),
            });
        }
        entry.data.extend_from_slice(row);
        entry.row_count = entry.row_count.saturating_add(1);
        Ok(())
    }

    /// Push a row of [`SurfaceValue`]s into `predicate` without per-row `Vec` allocation.
    pub fn push_values(&mut self, predicate: &str, row: &[SurfaceValue]) -> SurfaceResult<()> {
        let entry = self
            .relations
            .entry(predicate.to_owned())
            .or_insert_with(|| RawRelation {
                arity: row.len(),
                row_count: 0,
                data: Vec::new(),
            });
        if entry.arity != row.len() {
            return Err(SurfaceError::ArityMismatch {
                predicate: predicate.to_owned(),
                expected: entry.arity,
                found: row.len(),
            });
        }
        for value in row {
            let id = self.interner.intern_ref(value)?;
            entry.data.push(id);
        }
        entry.row_count = entry.row_count.saturating_add(1);
        Ok(())
    }

    /// Finalize into sorted, deduplicated [`NumberedFacts`].
    #[must_use]
    pub fn finish(self) -> NumberedFacts {
        let mut relations = BTreeMap::new();
        for (name, raw) in self.relations {
            let packed = PackedRelation::from_unsorted(raw.arity, raw.data, raw.row_count);
            relations.insert(name, packed);
        }
        NumberedFacts {
            interner: self.interner,
            relations,
        }
    }
}

/// Finalized densely numbered fact snapshot ready for zero-reinterning evaluation.
#[derive(Debug, Clone, Default)]
pub struct NumberedFacts {
    interner: ValueInterner,
    relations: BTreeMap<String, PackedRelation>,
}

impl NumberedFacts {
    pub fn predicates(&self) -> impl Iterator<Item = &str> {
        self.relations.keys().map(String::as_str)
    }

    #[must_use]
    pub fn relation(&self, predicate: &str) -> Option<&PackedRelation> {
        self.relations.get(predicate)
    }

    #[must_use]
    pub const fn interner(&self) -> &ValueInterner {
        &self.interner
    }

    #[must_use]
    pub fn total_facts(&self) -> usize {
        self.relations
            .values()
            .fold(0_usize, |acc, rel| acc.saturating_add(rel.len()))
    }
}
