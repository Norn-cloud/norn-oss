use std::cmp::Ordering;
use std::ops::Range;

use crate::validate::refusal;
use crate::{Code, Diagnostic};

pub(crate) fn as_usize(v: u32) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub(crate) fn to_u32(v: usize) -> Result<u32, Diagnostic> {
    u32::try_from(v).map_err(|_ovf| refusal(Code::BudgetExhausted, None, None))
}

#[derive(Clone, Default)]
pub(crate) struct PackedRows {
    pub(crate) arity: usize,
    pub(crate) count: usize,
    pub(crate) data: Vec<u32>,
}

impl PackedRows {
    pub(crate) fn new(arity: usize) -> Self {
        Self {
            arity,
            count: 0,
            data: Vec::new(),
        }
    }

    pub(crate) fn row(&self, idx: usize) -> &[u32] {
        if self.arity == 0 {
            return &[];
        }
        let start = idx.saturating_mul(self.arity);
        self.data
            .get(start..start.saturating_add(self.arity))
            .unwrap_or(&[])
    }

    pub(crate) fn push(&mut self, row: &[u32]) {
        self.data.extend_from_slice(row);
        self.count = self.count.saturating_add(1);
    }

    pub(crate) fn sort_and_dedup(&mut self) {
        if self.count <= 1 {
            return;
        }
        if self.arity == 0 {
            self.count = 1;
            return;
        }
        let mut order: Vec<usize> = (0..self.count).collect();
        order.sort_by(|&a, &b| self.row(a).cmp(self.row(b)));
        let mut sorted = Vec::with_capacity(self.data.len());
        let mut kept = 0_usize;
        let mut prev: Option<usize> = None;
        for idx in order {
            let cur = self.row(idx);
            if prev.is_none_or(|p| self.row(p) != cur) {
                sorted.extend_from_slice(cur);
                kept = kept.saturating_add(1);
                prev = Some(idx);
            }
        }
        self.data = sorted;
        self.count = kept;
    }

    pub(crate) fn prefix_range(&self, prefix: &[u32]) -> Range<usize> {
        if prefix.is_empty() {
            return 0..self.count;
        }
        let (mut lo, mut hi) = (0_usize, self.count);
        while lo < hi {
            let mid = lo.saturating_add(hi.saturating_sub(lo).wrapping_div(2));
            if self.row(mid) < prefix {
                lo = mid.saturating_add(1);
            } else {
                hi = mid;
            }
        }
        let mut end = lo;
        while end < self.count && self.row(end).starts_with(prefix) {
            end = end.saturating_add(1);
        }
        lo..end
    }
}

fn hash_row(row: &[u32]) -> usize {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &val in row {
        h ^= u64::from(val);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    usize::try_from(h).unwrap_or_else(|_| usize::try_from(h & u64::from(u32::MAX)).unwrap_or(0))
}

#[derive(Clone, Default)]
pub(crate) struct RowHashSet {
    buckets: Vec<u32>,
}

impl RowHashSet {
    fn probe(&self, rows: &PackedRows, target: &[u32]) -> (usize, bool) {
        let mask = self.buckets.len().saturating_sub(1);
        let mut slot = hash_row(target) & mask;
        loop {
            let entry = self.buckets.get(slot).copied().unwrap_or(0);
            if entry == 0 {
                return (slot, false);
            }
            if rows.row(as_usize(entry.saturating_sub(1))) == target {
                return (slot, true);
            }
            slot = slot.wrapping_add(1) & mask;
        }
    }

    pub(crate) fn contains(&self, rows: &PackedRows, target: &[u32]) -> bool {
        if rows.arity == 0 {
            rows.count > 0
        } else {
            !self.buckets.is_empty() && self.probe(rows, target).1
        }
    }

    pub(crate) fn rebuild(&mut self, rows: &PackedRows, needed: usize) -> Result<(), Diagnostic> {
        if rows.arity == 0 || needed == 0 {
            self.buckets.clear();
            return Ok(());
        }
        let mut cap = 8_usize;
        while needed.saturating_mul(2) > cap {
            cap = cap
                .checked_mul(2)
                .ok_or_else(|| refusal(Code::BudgetExhausted, None, None))?;
        }
        self.buckets.clear();
        self.buckets.resize(cap, 0);
        for idx in 0..rows.count {
            let tag = to_u32(idx.saturating_add(1))?;
            let (slot, _) = self.probe(rows, rows.row(idx));
            if let Some(cell) = self.buckets.get_mut(slot) {
                *cell = tag;
            }
        }
        Ok(())
    }

    pub(crate) fn insert(
        &mut self,
        rows: &mut PackedRows,
        target: &[u32],
    ) -> Result<bool, Diagnostic> {
        if rows.arity == 0 {
            let fresh = rows.count == 0;
            rows.count = 1;
            return Ok(fresh);
        }
        if !self.buckets.is_empty() && self.probe(rows, target).1 {
            return Ok(false);
        }
        let next = rows.count.saturating_add(1);
        if next.saturating_mul(2) > self.buckets.len() {
            self.rebuild(rows, next)?;
        }
        let (slot, _) = self.probe(rows, target);
        let tag = to_u32(rows.count.saturating_add(1))?;
        rows.push(target);
        if let Some(cell) = self.buckets.get_mut(slot) {
            *cell = tag;
        }
        Ok(true)
    }
}

fn cmp_row_key(row: &[u32], columns: &[usize], key: &[u32]) -> Ordering {
    columns
        .iter()
        .zip(key)
        .map(|(&col, &k)| row.get(col).copied().unwrap_or(0).cmp(&k))
        .find(|&ord| ord != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

#[derive(Clone)]
pub(crate) struct ColumnIndex {
    pub(crate) columns: Vec<usize>,
    pub(crate) order: Vec<u32>,
}

impl ColumnIndex {
    pub(crate) fn rebuild(&mut self, rows: &PackedRows) -> Result<(), Diagnostic> {
        self.order.clear();
        self.order.reserve(rows.count);
        for idx in 0..rows.count {
            self.order.push(to_u32(idx)?);
        }
        self.order.sort_unstable_by(|&a, &b| {
            let (ra, rb) = (rows.row(as_usize(a)), rows.row(as_usize(b)));
            self.columns
                .iter()
                .map(|&col| {
                    ra.get(col)
                        .copied()
                        .unwrap_or(0)
                        .cmp(&rb.get(col).copied().unwrap_or(0))
                })
                .find(|&ord| ord != Ordering::Equal)
                .unwrap_or_else(|| a.cmp(&b))
        });
        Ok(())
    }

    pub(crate) fn lookup_range(&self, rows: &PackedRows, key: &[u32]) -> Range<usize> {
        let start = self
            .order
            .partition_point(|&id| cmp_row_key(rows.row(as_usize(id)), &self.columns, key).is_lt());
        let tail = self.order.get(start..).unwrap_or(&[]);
        let len = tail
            .iter()
            .take_while(|&&id| cmp_row_key(rows.row(as_usize(id)), &self.columns, key).is_eq())
            .count();
        start..start.saturating_add(len)
    }
}

#[derive(Clone, Default)]
pub(crate) struct PackedTable {
    pub(crate) rows: PackedRows,
    pub(crate) lookup_set: RowHashSet,
    pub(crate) indexes: Vec<ColumnIndex>,
}

impl PackedTable {
    pub(crate) fn new(arity: usize) -> Self {
        Self {
            rows: PackedRows::new(arity),
            lookup_set: RowHashSet::default(),
            indexes: Vec::new(),
        }
    }

    pub(crate) fn ensure_index(&mut self, columns: &[usize]) -> usize {
        if let Some(pos) = self.indexes.iter().position(|i| i.columns == columns) {
            return pos;
        }
        self.indexes.push(ColumnIndex {
            columns: columns.to_vec(),
            order: Vec::new(),
        });
        self.indexes.len().saturating_sub(1)
    }

    pub(crate) fn index_cost(&self, new_rows: usize) -> Option<usize> {
        self.indexes.iter().try_fold(0_usize, |total, index| {
            let cost = new_rows.checked_mul(index.columns.len().saturating_add(self.rows.arity))?;
            total.checked_add(cost)
        })
    }

    pub(crate) fn rebuild_indexes(&mut self) -> Result<(), Diagnostic> {
        self.lookup_set.rebuild(&self.rows, self.rows.count)?;
        for index in &mut self.indexes {
            index.rebuild(&self.rows)?;
        }
        Ok(())
    }

    #[doc = " Linear `O(|R| + |Δ|)` sorted merge of already-sorted `incoming` rows into `self`."]
    pub(crate) fn merge(&mut self, incoming: &PackedRows) -> Result<(), Diagnostic> {
        if incoming.count == 0 {
            return Ok(());
        }
        if self.rows.count == 0 {
            self.rows = incoming.clone();
            return self.rebuild_indexes();
        }
        let arity = self.rows.arity;
        if arity == 0 {
            return Ok(());
        }
        let mut merged =
            Vec::with_capacity(self.rows.data.len().saturating_add(incoming.data.len()));
        let mut count = 0_usize;
        let (mut i, mut j) = (0_usize, 0_usize);
        while i < self.rows.count && j < incoming.count {
            let left = self.rows.row(i);
            let right = incoming.row(j);
            match left.cmp(right) {
                Ordering::Less => {
                    merged.extend_from_slice(left);
                    count = count.saturating_add(1);
                    i = i.saturating_add(1);
                }
                Ordering::Equal => {
                    merged.extend_from_slice(left);
                    count = count.saturating_add(1);
                    i = i.saturating_add(1);
                    j = j.saturating_add(1);
                }
                Ordering::Greater => {
                    merged.extend_from_slice(right);
                    count = count.saturating_add(1);
                    j = j.saturating_add(1);
                }
            }
        }
        if let Some(tail) = self.rows.data.get(i.saturating_mul(arity)..) {
            merged.extend_from_slice(tail);
            count = count.saturating_add(self.rows.count.saturating_sub(i));
        }
        if let Some(tail) = incoming.data.get(j.saturating_mul(arity)..) {
            merged.extend_from_slice(tail);
            count = count.saturating_add(incoming.count.saturating_sub(j));
        }
        self.rows.data = merged;
        self.rows.count = count;
        self.rebuild_indexes()
    }
}
