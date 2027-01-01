use std::cmp::Ordering;

use crate::validate::refusal;
use crate::{Code, Diagnostic};

pub(crate) fn as_usize(v: u32) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub(crate) fn to_u32(v: usize) -> Result<u32, Diagnostic> {
    u32::try_from(v).map_err(|_ovf| refusal(Code::BudgetExhausted, None, None))
}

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

    pub(crate) fn clear(&mut self) {
        self.data.clear();
        self.count = 0;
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

#[derive(Default)]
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
        self.index_from(rows, 0)
    }

    pub(crate) fn clear(&mut self) {
        self.buckets.clear();
    }

    fn index_from(&mut self, rows: &PackedRows, start: usize) -> Result<(), Diagnostic> {
        if rows.arity == 0 {
            return Ok(());
        }
        if rows.count.saturating_mul(2) > self.buckets.len() {
            return self.rebuild(rows, rows.count);
        }
        for idx in start..rows.count {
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
    if columns.is_empty() {
        return row.get(..key.len()).unwrap_or(row).cmp(key);
    }
    columns
        .iter()
        .zip(key)
        .map(|(&col, &k)| row.get(col).copied().unwrap_or(0).cmp(&k))
        .find(|&ord| ord != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

const MAX_RUNS: usize = 32;

pub(crate) struct MatchSlices<'a> {
    slices: [&'a [u32]; MAX_RUNS],
    len: usize,
    overflow: Vec<&'a [u32]>,
}

impl<'a> MatchSlices<'a> {
    fn empty() -> Self {
        Self {
            slices: [&[]; MAX_RUNS],
            len: 0,
            overflow: Vec::new(),
        }
    }

    fn push(&mut self, slice: &'a [u32]) {
        if slice.is_empty() {
            return;
        }
        if let Some(slot) = self.slices.get_mut(self.len) {
            *slot = slice;
            self.len = self.len.saturating_add(1);
        } else {
            self.overflow.push(slice);
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.slices
            .get(..self.len)
            .unwrap_or_default()
            .iter()
            .chain(&self.overflow)
            .flat_map(|slice| slice.iter().copied())
    }
}

fn cmp_rows(rows: &PackedRows, columns: &[usize], a: u32, b: u32) -> Ordering {
    let (ra, rb) = (rows.row(as_usize(a)), rows.row(as_usize(b)));
    columns
        .iter()
        .map(|&col| ra.get(col).cmp(&rb.get(col)))
        .find(|ord| !ord.is_eq())
        .unwrap_or_else(|| ra.cmp(rb))
}

fn merge_sorted_runs(
    rows: &PackedRows,
    columns: &[usize],
    left: &[u32],
    right: &[u32],
) -> Vec<u32> {
    let mut merged = Vec::with_capacity(left.len().saturating_add(right.len()));
    let mut li = 0_usize;
    let mut ri = 0_usize;
    while let (Some(&a), Some(&b)) = (left.get(li), right.get(ri)) {
        if cmp_rows(rows, columns, a, b).is_le() {
            merged.push(a);
            li = li.saturating_add(1);
        } else {
            merged.push(b);
            ri = ri.saturating_add(1);
        }
    }
    if let Some(rest) = left.get(li..) {
        merged.extend_from_slice(rest);
    }
    if let Some(rest) = right.get(ri..) {
        merged.extend_from_slice(rest);
    }
    merged
}

fn slice_run<'a>(order: &'a [u32], rows: &PackedRows, columns: &[usize], key: &[u32]) -> &'a [u32] {
    if key.is_empty() {
        return order;
    }
    let cmp = |id| cmp_row_key(rows.row(as_usize(id)), columns, key);
    let start = order.partition_point(|&id| cmp(id).is_lt());
    let tail = order.get(start..).unwrap_or_default();
    let end = tail.partition_point(|&id| cmp(id).is_eq());
    tail.get(..end).unwrap_or_default()
}

#[derive(Default)]
pub(crate) struct ColumnIndex {
    columns: Vec<usize>,
    runs: Vec<Vec<u32>>,
    recent: Vec<u32>,
}

impl ColumnIndex {
    fn extend(&mut self, rows: &PackedRows, start: usize) -> Result<(), Diagnostic> {
        self.recent.clear();
        for idx in start..rows.count {
            self.recent.push(to_u32(idx)?);
        }
        if self.recent.is_empty() {
            return Ok(());
        }
        self.recent
            .sort_unstable_by(|&a, &b| cmp_rows(rows, &self.columns, a, b));
        self.runs.push(self.recent.clone());
        while self.runs.len() >= 2 {
            let len = self.runs.len();
            let prev_len = self.runs.get(len.saturating_sub(2)).map_or(0, Vec::len);
            let last_len = self.runs.get(len.saturating_sub(1)).map_or(0, Vec::len);
            if len <= MAX_RUNS && prev_len > last_len.saturating_mul(2) {
                break;
            }
            let Some(right) = self.runs.pop() else {
                break;
            };
            let Some(left) = self.runs.pop() else {
                self.runs.push(right);
                break;
            };
            let merged = merge_sorted_runs(rows, &self.columns, &left, &right);
            self.runs.push(merged);
        }
        Ok(())
    }

    pub(crate) fn lookup<'a>(
        &'a self,
        rows: &PackedRows,
        key: &[u32],
        delta: bool,
    ) -> MatchSlices<'a> {
        let mut out = MatchSlices::empty();
        if delta && !self.recent.is_empty() {
            out.push(slice_run(&self.recent, rows, &self.columns, key));
            return out;
        }
        for run in &self.runs {
            out.push(slice_run(run, rows, &self.columns, key));
        }
        out
    }

    fn compact(&mut self, rows: &PackedRows) -> usize {
        if self.runs.len() <= 1 {
            return 0;
        }
        let mut moved = 0_usize;
        let mut merged = Vec::new();
        for run in self.runs.drain(..).rev() {
            if merged.is_empty() {
                merged = run;
            } else {
                moved = moved
                    .saturating_add(merged.len())
                    .saturating_add(run.len());
                merged = merge_sorted_runs(rows, &self.columns, &merged, &run);
            }
        }
        if !merged.is_empty() {
            self.runs.push(merged);
        }
        moved
    }

    pub(crate) fn sorted_ids(&self, rows: &PackedRows) -> Vec<u32> {
        let mut merged: Vec<u32> = Vec::new();
        for run in self.runs.iter().rev() {
            if merged.is_empty() {
                merged.clone_from(run);
            } else {
                merged = merge_sorted_runs(rows, &self.columns, &merged, run);
            }
        }
        merged
    }
}

pub(crate) struct PackedTable {
    pub(crate) rows: PackedRows,
    pub(crate) lookup_set: RowHashSet,
    pub(crate) primary: ColumnIndex,
    pub(crate) indexes: Vec<ColumnIndex>,
}

impl PackedTable {
    pub(crate) fn new(arity: usize) -> Self {
        Self {
            rows: PackedRows::new(arity),
            lookup_set: RowHashSet::default(),
            primary: ColumnIndex::default(),
            indexes: Vec::new(),
        }
    }

    pub(crate) fn ensure_index(&mut self, columns: &[usize]) -> usize {
        if let Some(pos) = self.indexes.iter().position(|i| i.columns == columns) {
            return pos;
        }
        self.indexes.push(ColumnIndex {
            columns: columns.to_vec(),
            ..ColumnIndex::default()
        });
        self.indexes.len().saturating_sub(1)
    }

    pub(crate) fn index_cost(&self, new_rows: usize) -> Option<usize> {
        let primary_cost = new_rows.checked_mul(self.rows.arity.saturating_add(1))?;
        let secondary = self.indexes.iter().try_fold(0_usize, |total, index| {
            let cost = new_rows.checked_mul(index.columns.len().saturating_add(self.rows.arity))?;
            total.checked_add(cost)
        })?;
        primary_cost.checked_add(secondary)
    }

    pub(crate) fn compact(&mut self) -> usize {
        let mut moved = self.primary.compact(&self.rows);
        for index in &mut self.indexes {
            moved = moved.saturating_add(index.compact(&self.rows));
        }
        moved
    }

    pub(crate) fn index_from(&mut self, start: usize) -> Result<(), Diagnostic> {
        self.lookup_set.index_from(&self.rows, start)?;
        self.primary.extend(&self.rows, start)?;
        for index in &mut self.indexes {
            index.extend(&self.rows, start)?;
        }
        Ok(())
    }

    pub(crate) fn append_fresh(&mut self, incoming: &mut PackedRows) -> Result<(), Diagnostic> {
        let start = self.rows.count;
        if start == 0 {
            std::mem::swap(&mut self.rows, incoming);
        } else {
            self.rows.count = start
                .checked_add(incoming.count)
                .ok_or_else(|| refusal(Code::BudgetExhausted, None, None))?;
            self.rows.data.append(&mut incoming.data);
            incoming.clear();
        }
        self.index_from(start)
    }
}
