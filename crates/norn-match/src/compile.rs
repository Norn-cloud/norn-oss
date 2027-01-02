use norn_ir::v2::idx::{ArmId, Idx};
use norn_ir::v2::matching::{HitPolicyV3, MatchTable};

use crate::analyze::{Budget, Exhausted, classes};
use crate::domain::{AtomSet, Dom, Matrix, arm_id, mix64};
use crate::{MatchError, MatchScrutinee, Value};

const DIRECT_TABLE_MAX_ATOMS: usize = 256;

const NO_TARGET: u32 = u32::MAX;

const INLINE_COLUMNS: usize = 8;

const DENSE_RANGE_MAX_ATOMS: usize = 4096;

const TABLE_FREE_PROBES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Dispatch {
    Table(Vec<u32>),
    Ranges(Vec<(u32, u32)>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Leaf(Option<ArmId>),
    Guard { arm: ArmId, otherwise: u32 },
    Test { column: usize, dispatch: Dispatch },
    Collect(Vec<(ArmId, bool)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlatNode {
    Leaf(Option<ArmId>),
    Guard {
        arm: ArmId,
        otherwise: u32,
    },
    Branch2 {
        column: u16,
        end: u16,
        max: u16,
        le: u32,
        gt: u32,
    },
    Table {
        column: u32,
        start: u32,
        len: u32,
    },
    Ranges {
        column: u32,
        start: u32,
        len: u32,
    },
    Collect {
        start: u32,
        len: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalStep {
    Guard(ArmId),
    Selected(ArmId),
    NoMatch,
}

#[doc = r"```compile_fail,E0451
use norn_match::{CompiledMatch, eval_match};
fn bypass(seed: CompiledMatch) {
    let forged = CompiledMatch { root: u32::MAX, ..seed };
    let _ = eval_match(&forged, &[], |_| true);
}
```"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledMatch {
    collect: bool,
    doms: Box<[Dom]>,
    nodes: Box<[FlatNode]>,
    table_pool: Box<[u32]>,
    range_pool: Box<[(u32, u32)]>,
    collect_pool: Box<[(ArmId, bool)]>,
    root: u32,
    inspected: Vec<Vec<usize>>,
    inspected_all: Vec<usize>,
}

const HASH_STEP: u64 = 0x517c_c1b7_2722_0a95;

#[inline]
fn hash_step(acc: u64, val: u64) -> u64 {
    (acc ^ val).wrapping_mul(HASH_STEP)
}

fn hash_node(node: &Node) -> u64 {
    let mut h = 0x9e37_79b9_7f4a_7c15_u64;
    match node {
        Node::Leaf(None) => h = hash_step(h, 1),
        Node::Leaf(Some(arm)) => {
            h = hash_step(h, 2);
            h = hash_step(h, u64::from(arm.raw()));
        }
        Node::Guard { arm, otherwise } => {
            h = hash_step(h, 3);
            h = hash_step(h, u64::from(arm.raw()));
            h = hash_step(h, u64::from(*otherwise));
        }
        Node::Test { column, dispatch } => {
            h = hash_step(h, 4);
            h = hash_step(h, u64::try_from(*column).unwrap_or(0));
            match dispatch {
                Dispatch::Table(targets) => {
                    h = hash_step(h, 5);
                    h = hash_step(h, u64::try_from(targets.len()).unwrap_or(0));
                    for &t in targets {
                        h = hash_step(h, u64::from(t));
                    }
                }
                Dispatch::Ranges(entries) => {
                    h = hash_step(h, 6);
                    h = hash_step(h, u64::try_from(entries.len()).unwrap_or(0));
                    for &(end, target) in entries {
                        h = hash_step(h, (u64::from(end).wrapping_shl(32)) | u64::from(target));
                    }
                }
            }
        }
        Node::Collect(arms) => {
            h = hash_step(h, 7);
            h = hash_step(h, u64::try_from(arms.len()).unwrap_or(0));
            for &(arm, guarded) in arms {
                h = hash_step(
                    h,
                    (u64::from(arm.raw()).wrapping_shl(1)) | u64::from(guarded),
                );
            }
        }
    }
    mix64(h)
}

fn hash_memo(rows: &[usize], context: &[AtomSet]) -> u64 {
    let mut h = 0x243f_6a88_85a3_08d3_u64;
    h = hash_step(h, u64::try_from(rows.len()).unwrap_or(0));
    for &at in rows {
        h = hash_step(h, u64::try_from(at).unwrap_or(0));
    }
    h = hash_step(h, u64::try_from(context.len()).unwrap_or(0));
    for set in context {
        let rs = set.ranges();
        h = hash_step(h, u64::try_from(rs.len()).unwrap_or(0));
        for &(lo, hi) in rs {
            h = hash_step(h, (u64::from(lo).wrapping_shl(32)) | u64::from(hi));
        }
    }
    mix64(h)
}

#[inline]
fn slot_index(hash: u64, mask: usize) -> usize {
    usize::try_from(hash & 0xffff_ffff).unwrap_or(0) & mask
}

struct InternTable {
    slots: Vec<(u64, u32)>,
    mask: usize,
    count: usize,
}

impl InternTable {
    fn new() -> Self {
        let cap = 64_usize;
        Self {
            slots: vec![(0, NO_TARGET); cap],
            mask: cap.saturating_sub(1),
            count: 0,
        }
    }

    fn grow(&mut self) -> Option<usize> {
        let new_cap = self.slots.len().checked_mul(2)?.max(64);
        let new_mask = new_cap.saturating_sub(1);
        let mut new_slots = vec![(0, NO_TARGET); new_cap];
        let mut excess = 0_usize;
        for &(hash, id) in &self.slots {
            if id == NO_TARGET {
                continue;
            }
            let mut pos = slot_index(hash, new_mask);
            for step in 0..new_cap {
                if let Some(slot) = new_slots.get_mut(pos)
                    && slot.1 == NO_TARGET
                {
                    *slot = (hash, id);
                    excess = excess
                        .saturating_add(step.saturating_add(1).saturating_sub(TABLE_FREE_PROBES));
                    break;
                }
                pos = pos.wrapping_add(1) & new_mask;
            }
        }
        self.slots = new_slots;
        self.mask = new_mask;
        Some(excess)
    }

    fn get(&self, hash: u64, node: &Node, nodes: &[Node]) -> (Option<u32>, usize) {
        let mut pos = slot_index(hash, self.mask);
        for step in 0..self.slots.len() {
            let (slot_hash, id) = self.slots.get(pos).copied().unwrap_or((0, NO_TARGET));
            if id == NO_TARGET {
                return (
                    None,
                    step.saturating_add(1).saturating_sub(TABLE_FREE_PROBES),
                );
            }
            if slot_hash == hash && nodes.get(node_at(id)) == Some(node) {
                return (
                    Some(id),
                    step.saturating_add(1).saturating_sub(TABLE_FREE_PROBES),
                );
            }
            pos = pos.wrapping_add(1) & self.mask;
        }
        (None, self.slots.len().saturating_sub(TABLE_FREE_PROBES))
    }

    fn insert(&mut self, hash: u64, id: u32) -> usize {
        let mut excess = 0_usize;
        if self.count.saturating_mul(2) >= self.slots.len() {
            let Some(grow_excess) = self.grow() else {
                return 0;
            };
            excess = grow_excess;
        }
        let mut pos = slot_index(hash, self.mask);
        for step in 0..self.slots.len() {
            if let Some(slot) = self.slots.get_mut(pos)
                && slot.1 == NO_TARGET
            {
                *slot = (hash, id);
                self.count = self.count.saturating_add(1);
                return excess
                    .saturating_add(step.saturating_add(1).saturating_sub(TABLE_FREE_PROBES));
            }
            pos = pos.wrapping_add(1) & self.mask;
        }
        excess.saturating_add(self.slots.len().saturating_sub(TABLE_FREE_PROBES))
    }
}

struct MemoEntry {
    hash: u64,
    rows: Vec<usize>,
    context: Vec<AtomSet>,
    id: u32,
}

struct MemoTable {
    entries: Vec<MemoEntry>,
    slots: Vec<u32>,
    mask: usize,
}

impl MemoTable {
    fn new() -> Self {
        let cap = 64_usize;
        Self {
            entries: Vec::new(),
            slots: vec![NO_TARGET; cap],
            mask: cap.saturating_sub(1),
        }
    }

    fn grow(&mut self) -> Option<usize> {
        let new_cap = self.slots.len().checked_mul(2)?.max(64);
        let new_mask = new_cap.saturating_sub(1);
        let mut new_slots = vec![NO_TARGET; new_cap];
        let mut excess = 0_usize;
        for (idx, entry) in self.entries.iter().enumerate() {
            let Ok(idx_u32) = u32::try_from(idx) else {
                continue;
            };
            let mut pos = slot_index(entry.hash, new_mask);
            for step in 0..new_cap {
                if let Some(slot) = new_slots.get_mut(pos)
                    && *slot == NO_TARGET
                {
                    *slot = idx_u32;
                    excess = excess
                        .saturating_add(step.saturating_add(1).saturating_sub(TABLE_FREE_PROBES));
                    break;
                }
                pos = pos.wrapping_add(1) & new_mask;
            }
        }
        self.slots = new_slots;
        self.mask = new_mask;
        Some(excess)
    }

    fn get(&self, hash: u64, rows: &[usize], context: &[AtomSet]) -> (Option<u32>, usize) {
        let mut pos = slot_index(hash, self.mask);
        for step in 0..self.slots.len() {
            let idx = self.slots.get(pos).copied().unwrap_or(NO_TARGET);
            if idx == NO_TARGET {
                return (
                    None,
                    step.saturating_add(1).saturating_sub(TABLE_FREE_PROBES),
                );
            }
            if let Some(entry) = self.entries.get(node_at(idx))
                && entry.hash == hash
                && entry.rows.as_slice() == rows
                && entry.context.as_slice() == context
            {
                return (
                    Some(entry.id),
                    step.saturating_add(1).saturating_sub(TABLE_FREE_PROBES),
                );
            }
            pos = pos.wrapping_add(1) & self.mask;
        }
        (None, self.slots.len().saturating_sub(TABLE_FREE_PROBES))
    }

    fn insert(&mut self, hash: u64, rows: Vec<usize>, context: Vec<AtomSet>, id: u32) -> usize {
        let mut excess = 0_usize;
        if self.entries.len().saturating_mul(2) >= self.slots.len() {
            let Some(grow_excess) = self.grow() else {
                return 0;
            };
            excess = grow_excess;
        }
        let Some(idx_u32) = u32::try_from(self.entries.len())
            .ok()
            .filter(|&id| id != NO_TARGET)
        else {
            return excess;
        };
        self.entries.push(MemoEntry {
            hash,
            rows,
            context,
            id,
        });
        let mut pos = slot_index(hash, self.mask);
        for step in 0..self.slots.len() {
            if let Some(slot) = self.slots.get_mut(pos)
                && *slot == NO_TARGET
            {
                *slot = idx_u32;
                return excess
                    .saturating_add(step.saturating_add(1).saturating_sub(TABLE_FREE_PROBES));
            }
            pos = pos.wrapping_add(1) & self.mask;
        }
        excess.saturating_add(self.slots.len().saturating_sub(TABLE_FREE_PROBES))
    }
}

struct Builder<'m> {
    matrix: &'m Matrix,
    cols: Vec<Vec<AtomSet>>,
    nodes: Vec<Node>,
    interned: InternTable,
    leaf_none: Option<u32>,
    memo: MemoTable,
    expansions: usize,
    max_nodes: usize,
    work: Budget,
    collect: bool,
}

const WORK_PER_NODE: u64 = 4096;

#[inline]
fn row(matrix: &Matrix, at: usize) -> &[AtomSet] {
    matrix.rows.get(at).map_or(&[][..], Vec::as_slice)
}

impl Builder<'_> {
    fn too_large(&self) -> MatchError {
        MatchError::TooLarge {
            bound: u64::try_from(self.max_nodes).unwrap_or(u64::MAX),
        }
    }

    fn alloc_node(&mut self, node: Node) -> Result<u32, MatchError> {
        if self.nodes.len() >= self.max_nodes {
            return Err(self.too_large());
        }
        let id = u32::try_from(self.nodes.len())
            .ok()
            .filter(|&id| id != NO_TARGET)
            .ok_or_else(|| self.too_large())?;
        self.nodes.push(node);
        Ok(id)
    }

    fn charge_excess_probes(&mut self, excess: usize) -> Result<(), MatchError> {
        if excess > 0 {
            let cost = u64::try_from(excess).unwrap_or(u64::MAX);
            self.work
                .charge_raw(cost)
                .map_err(|Exhausted| self.too_large())?;
        }
        Ok(())
    }

    fn intern(&mut self, node: Node) -> Result<u32, MatchError> {
        if matches!(node, Node::Leaf(None)) {
            if let Some(id) = self.leaf_none {
                return Ok(id);
            }
            let id = self.alloc_node(Node::Leaf(None))?;
            self.leaf_none = Some(id);
            return Ok(id);
        }
        let hash = hash_node(&node);
        let (found, probes) = self.interned.get(hash, &node, &self.nodes);
        self.charge_excess_probes(probes)?;
        if let Some(id) = found {
            return Ok(id);
        }
        let id = self.alloc_node(node)?;
        let insert_probes = self.interned.insert(hash, id);
        self.charge_excess_probes(insert_probes)?;
        Ok(id)
    }

    fn build(&mut self, rows: &[usize], context: &[AtomSet]) -> Result<u32, MatchError> {
        let hash = hash_memo(rows, context);
        let (found, probes) = self.memo.get(hash, rows, context);
        self.charge_excess_probes(probes)?;
        if let Some(id) = found {
            return Ok(id);
        }
        self.expansions = crate::soundness::reserve_expansion(self.expansions, self.max_nodes)
            .ok_or_else(|| self.too_large())?;
        let id = if self.collect {
            self.expand_collect(rows, context)?
        } else {
            self.expand(rows, context)?
        };
        let insert_probes = self.memo.insert(hash, rows.to_vec(), context.to_vec(), id);
        self.charge_excess_probes(insert_probes)?;
        Ok(id)
    }

    fn expand(&mut self, rows: &[usize], context: &[AtomSet]) -> Result<u32, MatchError> {
        let Some((first, rest)) = rows.split_first() else {
            return self.intern(Node::Leaf(None));
        };
        let matrix = self.matrix;
        let first_row = row(matrix, *first);
        let mut inline_nec = [0_usize; INLINE_COLUMNS];
        let mut nec_len = 0_usize;
        let mut heap_nec: Vec<usize> = Vec::new();
        for (col, (possible, pattern)) in context.iter().zip(first_row).enumerate() {
            let work = possible
                .range_count()
                .saturating_add(pattern.range_count())
                .max(1);
            self.work
                .charge(work)
                .map_err(|Exhausted| self.too_large())?;
            if !possible.is_subset(pattern) {
                if heap_nec.is_empty() {
                    if let Some(slot) = inline_nec.get_mut(nec_len) {
                        *slot = col;
                        nec_len = nec_len.saturating_add(1);
                    } else {
                        heap_nec.reserve(context.len());
                        heap_nec.extend_from_slice(&inline_nec);
                        heap_nec.push(col);
                    }
                } else {
                    heap_nec.push(col);
                }
            }
        }
        let necessary = if heap_nec.is_empty() {
            inline_nec.get(..nec_len).unwrap_or(&[])
        } else {
            heap_nec.as_slice()
        };
        let column = match necessary {
            [] => {
                let arm = arm_id(*first);
                if matrix.guarded.get(*first).copied().unwrap_or(false) {
                    let otherwise = self.build(rest, context)?;
                    return self.intern(Node::Guard { arm, otherwise });
                }
                return self.intern(Node::Leaf(Some(arm)));
            }
            [only] => *only,
            candidates => self.choose_column(candidates, rows, context)?,
        };
        self.split(rows, context, column)
    }

    fn choose_column(
        &mut self,
        candidates: &[usize],
        rows: &[usize],
        context: &[AtomSet],
    ) -> Result<usize, MatchError> {
        let mut best_col = candidates.first().copied().unwrap_or(0);
        let mut best_score = (0_usize, usize::MAX);
        for &col in candidates {
            let Some(possible) = context.get(col) else {
                continue;
            };
            let col_pats = self.cols.get(col).map_or(&[][..], Vec::as_slice);
            let possible_ranges = possible.range_count();
            let mut non_wild = 0_usize;
            let mut range_sum = 0_usize;
            let mut col_work = 0_u64;
            for &at in rows {
                let Some(pattern) = col_pats.get(at) else {
                    continue;
                };
                let pat_ranges = pattern.range_count();
                let work = u64::try_from(possible_ranges.saturating_add(pat_ranges).max(1))
                    .unwrap_or(u64::MAX);
                col_work = col_work.saturating_add(work);
                if !possible.is_subset(pattern) {
                    non_wild = non_wild.saturating_add(1);
                    range_sum = range_sum.saturating_add(pat_ranges);
                }
            }
            self.work
                .charge_raw(col_work)
                .map_err(|Exhausted| self.too_large())?;
            if non_wild > best_score.0 || (non_wild == best_score.0 && range_sum < best_score.1) {
                best_score = (non_wild, range_sum);
                best_col = col;
            }
        }
        Ok(best_col)
    }

    fn expand_collect(&mut self, rows: &[usize], context: &[AtomSet]) -> Result<u32, MatchError> {
        let matrix = self.matrix;
        let mut live = Vec::with_capacity(rows.len());
        let mut inline_counts = [0_usize; INLINE_COLUMNS];
        let mut heap_counts: Vec<usize> = if context.len() <= INLINE_COLUMNS {
            Vec::new()
        } else {
            vec![0_usize; context.len()]
        };
        let col_counts = if context.len() <= INLINE_COLUMNS {
            inline_counts.get_mut(..context.len()).unwrap_or(&mut [])
        } else {
            heap_counts.as_mut_slice()
        };
        for &at in rows {
            let pats = row(matrix, at);
            let mut meets = true;
            for (possible, pattern) in context.iter().zip(pats) {
                let work = possible
                    .range_count()
                    .saturating_add(pattern.range_count())
                    .max(1);
                self.work
                    .charge(work)
                    .map_err(|Exhausted| self.too_large())?;
                if !possible.intersects(pattern) {
                    meets = false;
                    break;
                }
            }
            if meets {
                for ((possible, pattern), slot) in
                    context.iter().zip(pats).zip(col_counts.iter_mut())
                {
                    if !possible.is_subset(pattern) {
                        *slot = slot.saturating_add(1);
                    }
                }
                live.push(at);
            }
        }
        let best_col = col_counts
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0)
            .max_by(|(col_a, count_a), (col_b, count_b)| {
                count_a.cmp(count_b).then(col_b.cmp(col_a))
            })
            .map(|(col, _)| col);
        if let Some(column) = best_col {
            self.split(&live, context, column)
        } else {
            let arms = live.into_iter().map(|at| {
                let guarded = matrix.guarded.get(at).copied().unwrap_or(false);
                (arm_id(at), guarded)
            });
            self.intern(Node::Collect(arms.collect()))
        }
    }

    fn split(
        &mut self,
        rows: &[usize],
        context: &[AtomSet],
        column: usize,
    ) -> Result<u32, MatchError> {
        let matrix = self.matrix;
        let possible = context.get(column).cloned().unwrap_or_default();
        let split = {
            let col_pats = self.cols.get(column).map_or(&[][..], Vec::as_slice);
            let sets: Vec<&AtomSet> = rows.iter().filter_map(|&at| col_pats.get(at)).collect();
            classes(&possible, &sets, &mut self.work).map_err(|Exhausted| self.too_large())?
        };
        let mut branches: Vec<(AtomSet, u32)> = Vec::with_capacity(split.len());
        let mut first_child: Option<u32> = None;
        let mut same_child = true;
        let mut narrowed: Vec<usize> = Vec::with_capacity(rows.len());
        let mut inner: Vec<AtomSet> = context.to_vec();
        for class in split {
            let Some(atom) = class.first() else {
                continue;
            };
            narrowed.clear();
            let col_pats = self.cols.get(column).map_or(&[][..], Vec::as_slice);
            for &at in rows {
                if col_pats.get(at).is_some_and(|set| set.holds(atom)) {
                    narrowed.push(at);
                }
            }
            if let Some(slot) = inner.get_mut(column) {
                slot.clone_from(&class);
            }
            let child = self.build(&narrowed, &inner)?;
            match first_child {
                None => first_child = Some(child),
                Some(first) if first != child => same_child = false,
                Some(_) => {}
            }
            branches.push((class, child));
        }
        if same_child && let Some(only) = first_child {
            return Ok(only);
        }
        let dom_len = matrix
            .doms
            .get(column)
            .and_then(|dom| usize::try_from(dom.len()).ok())
            .unwrap_or(usize::MAX);
        let dispatch = if dom_len <= DIRECT_TABLE_MAX_ATOMS {
            let mut targets = vec![NO_TARGET; dom_len];
            for (set, child) in branches {
                for atom in set.atoms() {
                    if let Some(slot) = usize::try_from(atom)
                        .ok()
                        .and_then(|idx| targets.get_mut(idx))
                    {
                        *slot = child;
                    }
                }
            }
            Dispatch::Table(targets)
        } else {
            let mut spans: Vec<(u32, u32, u32)> = Vec::with_capacity(branches.len());
            for (set, child) in branches {
                for &(lo, hi) in set.ranges() {
                    spans.push((lo, hi, child));
                }
            }
            spans.sort_unstable_by_key(|span| span.0);
            let mut entries: Vec<(u32, u32)> = Vec::with_capacity(spans.len());
            let mut cursor = 0_u32;
            let mut cursor_done = false;
            for (lo, hi, child) in spans {
                if !cursor_done && lo > cursor {
                    let gap_end = lo.saturating_sub(1);
                    if let Some(last) = entries.last_mut()
                        && last.1 == NO_TARGET
                    {
                        last.0 = gap_end;
                    } else {
                        entries.push((gap_end, NO_TARGET));
                    }
                }
                if let Some(last) = entries.last_mut()
                    && last.1 == child
                    && !cursor_done
                    && lo == cursor
                {
                    last.0 = hi;
                } else {
                    entries.push((hi, child));
                }
                if let Some(next) = hi.checked_add(1) {
                    cursor = next;
                } else {
                    cursor_done = true;
                }
            }
            Dispatch::Ranges(entries)
        };
        self.intern(Node::Test { column, dispatch })
    }
}

fn try_branch2_from_table(column: usize, targets: &[u32]) -> Option<FlatNode> {
    let col = u16::try_from(column).ok()?;
    let max_idx = targets.len().checked_sub(1)?;
    let max = u16::try_from(max_idx).ok()?;
    let &le = targets.first()?;
    let split_at = targets.iter().position(|&target| target != le)?;
    let &gt = targets.get(split_at)?;
    if targets.get(split_at..)?.iter().all(|&target| target == gt) {
        let end = u16::try_from(split_at.checked_sub(1)?).ok()?;
        Some(FlatNode::Branch2 {
            column: col,
            end,
            max,
            le,
            gt,
        })
    } else {
        None
    }
}

fn try_branch2_from_ranges(column: usize, entries: &[(u32, u32)]) -> Option<FlatNode> {
    let [(end, le), (max, gt)] = entries else {
        return None;
    };
    Some(FlatNode::Branch2 {
        column: u16::try_from(column).ok()?,
        end: u16::try_from(*end).ok()?,
        max: u16::try_from(*max).ok()?,
        le: *le,
        gt: *gt,
    })
}

fn try_dense_table_from_ranges(
    column: usize,
    entries: &[(u32, u32)],
    table_pool: &mut Vec<u32>,
) -> Option<FlatNode> {
    if entries.len() <= 4 {
        return None;
    }
    let &(max_atom, _) = entries.last()?;
    let span = usize::try_from(max_atom).ok()?.checked_add(1)?;
    if span > DENSE_RANGE_MAX_ATOMS || span > entries.len().saturating_mul(2) {
        return None;
    }
    let start = u32::try_from(table_pool.len()).ok()?;
    let len = u32::try_from(span).ok()?;
    let col = u32::try_from(column).ok()?;
    table_pool.reserve(span);
    let mut cursor = 0_u32;
    for &(hi, target) in entries {
        if hi < cursor {
            continue;
        }
        let count = usize::try_from(hi.wrapping_sub(cursor))
            .ok()?
            .checked_add(1)?;
        table_pool.resize(table_pool.len().saturating_add(count), target);
        if let Some(next) = hi.checked_add(1) {
            cursor = next;
        } else {
            break;
        }
    }
    Some(FlatNode::Table {
        column: col,
        start,
        len,
    })
}

struct Flattened {
    nodes: Box<[FlatNode]>,
    table_pool: Box<[u32]>,
    range_pool: Box<[(u32, u32)]>,
    collect_pool: Box<[(ArmId, bool)]>,
}

fn flatten_nodes(nodes: Vec<Node>, max_nodes: usize) -> Result<Flattened, MatchError> {
    let too_large = || MatchError::TooLarge {
        bound: u64::try_from(max_nodes).unwrap_or(u64::MAX),
    };
    let mut flat = Vec::with_capacity(nodes.len());
    let mut table_pool: Vec<u32> = Vec::new();
    let mut range_pool: Vec<(u32, u32)> = Vec::new();
    let mut collect_pool: Vec<(ArmId, bool)> = Vec::new();
    for node in nodes {
        let flattened = match node {
            Node::Leaf(arm) => FlatNode::Leaf(arm),
            Node::Guard { arm, otherwise } => FlatNode::Guard { arm, otherwise },
            Node::Test { column, dispatch } => match dispatch {
                Dispatch::Table(targets) => {
                    if let Some(branch) = try_branch2_from_table(column, &targets) {
                        branch
                    } else {
                        let start = u32::try_from(table_pool.len()).ok().ok_or_else(too_large)?;
                        let len = u32::try_from(targets.len()).ok().ok_or_else(too_large)?;
                        let col = u32::try_from(column).ok().ok_or_else(too_large)?;
                        table_pool.extend_from_slice(&targets);
                        FlatNode::Table {
                            column: col,
                            start,
                            len,
                        }
                    }
                }
                Dispatch::Ranges(entries) => {
                    if let Some(branch) = try_branch2_from_ranges(column, &entries) {
                        branch
                    } else if let Some(dense) =
                        try_dense_table_from_ranges(column, &entries, &mut table_pool)
                    {
                        dense
                    } else {
                        let start = u32::try_from(range_pool.len()).ok().ok_or_else(too_large)?;
                        let len = u32::try_from(entries.len()).ok().ok_or_else(too_large)?;
                        let col = u32::try_from(column).ok().ok_or_else(too_large)?;
                        range_pool.extend_from_slice(&entries);
                        FlatNode::Ranges {
                            column: col,
                            start,
                            len,
                        }
                    }
                }
            },
            Node::Collect(arms) => {
                let start = u32::try_from(collect_pool.len())
                    .ok()
                    .ok_or_else(too_large)?;
                let len = u32::try_from(arms.len()).ok().ok_or_else(too_large)?;
                collect_pool.extend_from_slice(&arms);
                FlatNode::Collect { start, len }
            }
        };
        flat.push(flattened);
    }
    Ok(Flattened {
        nodes: flat.into_boxed_slice(),
        table_pool: table_pool.into_boxed_slice(),
        range_pool: range_pool.into_boxed_slice(),
        collect_pool: collect_pool.into_boxed_slice(),
    })
}

pub fn compile_match(table: &MatchTable, max_nodes: usize) -> Result<CompiledMatch, MatchError> {
    let collect = match table.hit_policy {
        HitPolicyV3::Collect => true,
        HitPolicyV3::First | HitPolicyV3::Unique => false,
    };
    let matrix = Matrix::new(table)?;
    let width = matrix.doms.len();
    let mut cols: Vec<Vec<AtomSet>> = (0..width)
        .map(|_| Vec::with_capacity(matrix.rows.len()))
        .collect();
    for r in &matrix.rows {
        for (pat, col_vec) in r.iter().zip(&mut cols) {
            col_vec.push(pat.clone());
        }
    }
    let mut builder = Builder {
        matrix: &matrix,
        cols,
        nodes: Vec::new(),
        interned: InternTable::new(),
        leaf_none: None,
        memo: MemoTable::new(),
        expansions: 0,
        max_nodes,
        work: Budget::new(
            u64::try_from(max_nodes)
                .unwrap_or(u64::MAX)
                .saturating_mul(WORK_PER_NODE),
        ),
        collect,
    };
    let rows: Vec<usize> = (0..matrix.rows.len()).collect();
    let full = matrix.full();
    let root = builder.build(&rows, &full)?;
    let flattened = flatten_nodes(builder.nodes, max_nodes)?;
    let mut seen_flags = vec![false; width];
    let mut current_seen: Vec<usize> = Vec::with_capacity(width);
    let mut inspected = Vec::with_capacity(matrix.rows.len());
    for row in &matrix.rows {
        let mut changed = false;
        for (column, (set, all)) in row.iter().zip(&full).enumerate() {
            if set != all
                && let Some(flag) = seen_flags.get_mut(column)
                && !*flag
            {
                *flag = true;
                changed = true;
            }
        }
        if changed {
            current_seen.clear();
            for (col, &flag) in seen_flags.iter().enumerate() {
                if flag {
                    current_seen.push(col);
                }
            }
        }
        inspected.push(current_seen.clone());
    }
    Ok(CompiledMatch {
        collect,
        doms: matrix.doms.into_boxed_slice(),
        nodes: flattened.nodes,
        table_pool: flattened.table_pool,
        range_pool: flattened.range_pool,
        collect_pool: flattened.collect_pool,
        root,
        inspected,
        inspected_all: current_seen,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct MatchColumn<'a>(&'a Dom);

impl MatchColumn<'_> {
    #[inline]
    #[must_use]
    pub fn atom_of_scrutinee(self, value: &MatchScrutinee<'_>) -> Option<u32> {
        self.0.atom_of_scrutinee(value)
    }

    #[inline]
    #[must_use]
    pub fn atom_of_bool(self, flag: bool) -> Option<u32> {
        self.0.atom_of_bool(flag)
    }

    #[inline]
    #[must_use]
    pub fn atom_of_int(self, int: i64) -> Option<u32> {
        self.0.atom_of_int(int)
    }

    #[inline]
    #[must_use]
    pub fn atom_of_dec(self, mantissa: i128, scale: u8) -> Option<u32> {
        self.0.atom_of_dec(mantissa, scale)
    }

    #[inline]
    #[must_use]
    pub fn atom_of_enum(self, name: &str) -> Option<u32> {
        self.0.atom_of_enum(name)
    }

    #[inline]
    #[must_use]
    pub fn atom_of_text(self, text: &str) -> Option<u32> {
        self.0.atom_of_text(text)
    }

    #[inline]
    #[must_use]
    pub fn atom_of_absent(self) -> Option<u32> {
        self.0.opt_inner().map(|_| 0)
    }

    #[inline]
    #[must_use]
    pub fn opt_inner(self) -> Option<Self> {
        self.0.opt_inner().map(Self)
    }
}

impl CompiledMatch {
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[must_use]
    pub fn column_count(&self) -> usize {
        self.doms.len()
    }

    #[must_use]
    pub const fn is_collect(&self) -> bool {
        self.collect
    }

    #[must_use]
    pub fn inspected_columns(&self, selected: Option<ArmId>) -> &[usize] {
        selected
            .and_then(|arm| usize::try_from(arm.raw()).ok())
            .and_then(|at| self.inspected.get(at))
            .unwrap_or(&self.inspected_all)
    }

    #[inline]
    fn collect_slice(&self, start: u32, len: u32) -> &[(ArmId, bool)] {
        let Ok(from) = usize::try_from(start) else {
            return &[];
        };
        let Some(end) = usize::try_from(len)
            .ok()
            .and_then(|count| from.checked_add(count))
        else {
            return &[];
        };
        self.collect_pool.get(from..end).unwrap_or(&[])
    }

    #[inline]
    pub fn collect_candidates_from_atoms(
        &self,
        mut atom_of: impl FnMut(usize, MatchColumn<'_>) -> Option<u32>,
    ) -> Result<&[(ArmId, bool)], MatchError> {
        let atoms = build_atoms_from_fn(&self.doms, &mut atom_of)?;
        let atoms_slice = atoms.as_slice();
        let nodes = &*self.nodes;
        let mut node = self.root;
        loop {
            match nodes.get(node_at(node)).copied() {
                Some(FlatNode::Collect { start, len }) => return Ok(self.collect_slice(start, len)),
                Some(FlatNode::Branch2 {
                    column,
                    end,
                    max,
                    le,
                    gt,
                }) => {
                    let col = usize::from(column);
                    node = dispatch_branch2(atoms_slice, col, end, max, le, gt)?;
                }
                Some(FlatNode::Table { column, start, len }) => {
                    let col = usize::try_from(column).unwrap_or(usize::MAX);
                    node = atoms_slice
                        .get(col)
                        .and_then(|&atom| dispatch_table(&self.table_pool, start, len, atom))
                        .ok_or(MatchError::BadValue { column: col })?;
                }
                Some(FlatNode::Ranges { column, start, len }) => {
                    let col = usize::try_from(column).unwrap_or(usize::MAX);
                    node = atoms_slice
                        .get(col)
                        .and_then(|&atom| dispatch_ranges(&self.range_pool, start, len, atom))
                        .ok_or(MatchError::BadValue { column: col })?;
                }
                Some(FlatNode::Leaf(_) | FlatNode::Guard { .. }) | None => return Ok(&[]),
            }
        }
    }
}

#[inline]
fn build_atoms_from_fn(
    doms: &[Dom],
    atom_of: &mut impl FnMut(usize, MatchColumn<'_>) -> Option<u32>,
) -> Result<Atoms, MatchError> {
    if doms.len() <= INLINE_COLUMNS {
        let mut data = [0_u32; INLINE_COLUMNS];
        for (column, (dom, slot)) in doms.iter().zip(data.iter_mut()).enumerate() {
            *slot = atom_of(column, MatchColumn(dom)).ok_or(MatchError::BadValue { column })?;
        }
        let len = u8::try_from(doms.len()).unwrap_or(0);
        Ok(Atoms::Inline { data, len })
    } else {
        let mut vec = Vec::with_capacity(doms.len());
        for (column, dom) in doms.iter().enumerate() {
            vec.push(atom_of(column, MatchColumn(dom)).ok_or(MatchError::BadValue { column })?);
        }
        Ok(Atoms::Heap(vec))
    }
}

#[inline]
fn build_atoms_from_values(doms: &[Dom], values: &[Value]) -> Result<Atoms, MatchError> {
    if values.len() != doms.len() {
        return Err(MatchError::ValueCount {
            expected: doms.len(),
            found: values.len(),
        });
    }
    if values.len() <= INLINE_COLUMNS {
        let mut data = [0_u32; INLINE_COLUMNS];
        for (column, ((dom, value), slot)) in
            doms.iter().zip(values).zip(data.iter_mut()).enumerate()
        {
            *slot = dom.atom_of(value).ok_or(MatchError::BadValue { column })?;
        }
        let len = u8::try_from(values.len()).unwrap_or(0);
        Ok(Atoms::Inline { data, len })
    } else {
        let mut vec = Vec::with_capacity(values.len());
        for (column, (dom, value)) in doms.iter().zip(values).enumerate() {
            vec.push(dom.atom_of(value).ok_or(MatchError::BadValue { column })?);
        }
        Ok(Atoms::Heap(vec))
    }
}

#[inline]
fn build_atoms_from_scrutinees(
    doms: &[Dom],
    values: &[MatchScrutinee<'_>],
) -> Result<Atoms, MatchError> {
    if values.len() != doms.len() {
        return Err(MatchError::ValueCount {
            expected: doms.len(),
            found: values.len(),
        });
    }
    if values.len() <= INLINE_COLUMNS {
        let mut data = [0_u32; INLINE_COLUMNS];
        for (column, ((dom, value), slot)) in
            doms.iter().zip(values).zip(data.iter_mut()).enumerate()
        {
            *slot = dom
                .atom_of_scrutinee(value)
                .ok_or(MatchError::BadValue { column })?;
        }
        let len = u8::try_from(values.len()).unwrap_or(0);
        Ok(Atoms::Inline { data, len })
    } else {
        let mut vec = Vec::with_capacity(values.len());
        for (column, (dom, value)) in doms.iter().zip(values).enumerate() {
            vec.push(
                dom.atom_of_scrutinee(value)
                    .ok_or(MatchError::BadValue { column })?,
            );
        }
        Ok(Atoms::Heap(vec))
    }
}

#[derive(Debug, Clone)]
enum Atoms {
    Inline {
        data: [u32; INLINE_COLUMNS],
        len: u8,
    },
    Heap(Vec<u32>),
}

impl Atoms {
    #[inline]
    fn as_slice(&self) -> &[u32] {
        match self {
            Self::Inline { data, len } => data.get(..usize::from(*len)).unwrap_or(&[]),
            Self::Heap(vec) => vec.as_slice(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum CursorState {
    Running,
    Awaiting(ArmId),
    Done(EvalStep),
}

#[derive(Debug, Clone)]
pub struct MatchCursor<'c> {
    compiled: &'c CompiledMatch,
    atoms: Atoms,
    node: u32,
    state: CursorState,
}

impl<'c> MatchCursor<'c> {
    #[inline]
    pub fn new(compiled: &'c CompiledMatch, values: &[Value]) -> Result<Self, MatchError> {
        if compiled.collect {
            return Err(MatchError::CollectPolicy);
        }
        Self::at_root(compiled, values)
    }

    #[inline]
    pub fn from_scrutinees(
        compiled: &'c CompiledMatch,
        values: &[MatchScrutinee<'_>],
    ) -> Result<Self, MatchError> {
        if compiled.collect {
            return Err(MatchError::CollectPolicy);
        }
        let atoms = build_atoms_from_scrutinees(&compiled.doms, values)?;
        Ok(Self {
            compiled,
            atoms,
            node: compiled.root,
            state: CursorState::Running,
        })
    }

    #[inline]
    pub fn from_atoms(
        compiled: &'c CompiledMatch,
        mut atom_of: impl FnMut(usize, MatchColumn<'_>) -> Option<u32>,
    ) -> Result<Self, MatchError> {
        if compiled.collect {
            return Err(MatchError::CollectPolicy);
        }
        let atoms = build_atoms_from_fn(&compiled.doms, &mut atom_of)?;
        Ok(Self {
            compiled,
            atoms,
            node: compiled.root,
            state: CursorState::Running,
        })
    }

    #[inline]
    fn at_root(compiled: &'c CompiledMatch, values: &[Value]) -> Result<Self, MatchError> {
        let atoms = build_atoms_from_values(&compiled.doms, values)?;
        Ok(Self {
            compiled,
            atoms,
            node: compiled.root,
            state: CursorState::Running,
        })
    }
}

#[inline]
fn dispatch_branch2(
    atoms: &[u32],
    column: usize,
    end: u16,
    max: u16,
    le: u32,
    gt: u32,
) -> Result<u32, MatchError> {
    let atom = atoms
        .get(column)
        .copied()
        .ok_or(MatchError::BadValue { column })?;
    if atom > u32::from(max) {
        return Err(MatchError::BadValue { column });
    }
    let target = if atom <= u32::from(end) { le } else { gt };
    if target == NO_TARGET {
        return Err(MatchError::BadValue { column });
    }
    Ok(target)
}

#[inline]
fn dispatch_table(pool: &[u32], start: u32, len: u32, atom: u32) -> Option<u32> {
    if atom >= len {
        return None;
    }
    let idx = usize::try_from(start)
        .ok()?
        .wrapping_add(usize::try_from(atom).ok()?);
    pool.get(idx).copied().filter(|&target| target != NO_TARGET)
}

#[inline]
fn dispatch_ranges(pool: &[(u32, u32)], start: u32, len: u32, atom: u32) -> Option<u32> {
    let from = usize::try_from(start).ok()?;
    let count = usize::try_from(len).ok()?;
    let end = from.wrapping_add(count);
    let entries = pool.get(from..end)?;
    let at = entries.partition_point(|&(hi, _)| hi < atom);
    entries
        .get(at)
        .map(|&(_, target)| target)
        .filter(|&target| target != NO_TARGET)
}

#[inline]
fn node_at(id: u32) -> usize {
    usize::try_from(id).unwrap_or(usize::MAX)
}

#[inline]
pub fn step_match(
    cursor: &mut MatchCursor<'_>,
    guard: Option<bool>,
) -> Result<EvalStep, MatchError> {
    let compiled = cursor.compiled;
    let nodes = &*compiled.nodes;
    let mut node = cursor.node;
    match (cursor.state, guard) {
        (CursorState::Done(done), _) => return Ok(done),
        (CursorState::Awaiting(arm), Some(true)) => {
            let step = EvalStep::Selected(arm);
            cursor.state = CursorState::Done(step);
            return Ok(step);
        }
        (CursorState::Awaiting(_), Some(false)) => {
            let Some(FlatNode::Guard { otherwise, .. }) = nodes.get(node_at(node)).copied() else {
                return Err(MatchError::GuardProtocol);
            };
            cursor.state = CursorState::Running;
            node = otherwise;
            cursor.node = otherwise;
        }
        (CursorState::Awaiting(_), None) | (CursorState::Running, Some(_)) => {
            return Err(MatchError::GuardProtocol);
        }
        (CursorState::Running, None) => {}
    }
    let atoms = cursor.atoms.as_slice();
    loop {
        match nodes.get(node_at(node)).copied() {
            Some(FlatNode::Leaf(Some(arm))) => {
                cursor.node = node;
                let step = EvalStep::Selected(arm);
                cursor.state = CursorState::Done(step);
                return Ok(step);
            }
            Some(FlatNode::Leaf(None) | FlatNode::Collect { .. }) | None => {
                cursor.node = node;
                cursor.state = CursorState::Done(EvalStep::NoMatch);
                return Ok(EvalStep::NoMatch);
            }
            Some(FlatNode::Guard { arm, .. }) => {
                cursor.node = node;
                cursor.state = CursorState::Awaiting(arm);
                return Ok(EvalStep::Guard(arm));
            }
            Some(FlatNode::Branch2 {
                column,
                end,
                max,
                le,
                gt,
            }) => {
                let col = usize::from(column);
                match dispatch_branch2(atoms, col, end, max, le, gt) {
                    Ok(next) => node = next,
                    Err(err) => {
                        cursor.node = node;
                        return Err(err);
                    }
                }
            }
            Some(FlatNode::Table { column, start, len }) => {
                let col = usize::try_from(column).unwrap_or(usize::MAX);
                if let Some(next) = atoms
                    .get(col)
                    .and_then(|&atom| dispatch_table(&compiled.table_pool, start, len, atom))
                {
                    node = next;
                } else {
                    cursor.node = node;
                    return Err(MatchError::BadValue { column: col });
                }
            }
            Some(FlatNode::Ranges { column, start, len }) => {
                let col = usize::try_from(column).unwrap_or(usize::MAX);
                if let Some(next) = atoms
                    .get(col)
                    .and_then(|&atom| dispatch_ranges(&compiled.range_pool, start, len, atom))
                {
                    node = next;
                } else {
                    cursor.node = node;
                    return Err(MatchError::BadValue { column: col });
                }
            }
        }
    }
}

#[inline]
pub fn eval_match(
    compiled: &CompiledMatch,
    values: &[Value],
    mut guard: impl FnMut(ArmId) -> bool,
) -> Result<Option<ArmId>, MatchError> {
    if compiled.collect {
        return Err(MatchError::CollectPolicy);
    }
    let atoms = build_atoms_from_values(&compiled.doms, values)?;
    let atoms_slice = atoms.as_slice();
    let nodes = &*compiled.nodes;
    let mut node = compiled.root;
    loop {
        match nodes.get(node_at(node)).copied() {
            Some(FlatNode::Leaf(arm)) => return Ok(arm),
            Some(FlatNode::Guard { arm, otherwise }) => {
                if guard(arm) {
                    return Ok(Some(arm));
                }
                node = otherwise;
            }
            Some(FlatNode::Branch2 {
                column,
                end,
                max,
                le,
                gt,
            }) => {
                let col = usize::from(column);
                node = dispatch_branch2(atoms_slice, col, end, max, le, gt)?;
            }
            Some(FlatNode::Table { column, start, len }) => {
                let col = usize::try_from(column).unwrap_or(usize::MAX);
                node = atoms_slice
                    .get(col)
                    .and_then(|&atom| dispatch_table(&compiled.table_pool, start, len, atom))
                    .ok_or(MatchError::BadValue { column: col })?;
            }
            Some(FlatNode::Ranges { column, start, len }) => {
                let col = usize::try_from(column).unwrap_or(usize::MAX);
                node = atoms_slice
                    .get(col)
                    .and_then(|&atom| dispatch_ranges(&compiled.range_pool, start, len, atom))
                    .ok_or(MatchError::BadValue { column: col })?;
            }
            Some(FlatNode::Collect { .. }) | None => return Ok(None),
        }
    }
}

#[inline]
pub fn eval_match_all(
    compiled: &CompiledMatch,
    values: &[Value],
    mut guard: impl FnMut(ArmId) -> bool,
) -> Result<Vec<ArmId>, MatchError> {
    if !compiled.collect {
        return eval_match(compiled, values, guard).map(|arm| arm.into_iter().collect());
    }
    let atoms = build_atoms_from_values(&compiled.doms, values)?;
    let atoms_slice = atoms.as_slice();
    let nodes = &*compiled.nodes;
    let mut node = compiled.root;
    loop {
        match nodes.get(node_at(node)).copied() {
            Some(FlatNode::Collect { start, len }) => {
                let arms = compiled.collect_slice(start, len);
                return Ok(arms
                    .iter()
                    .filter(|(arm, guarded)| !*guarded || guard(*arm))
                    .map(|(arm, _)| *arm)
                    .collect());
            }
            Some(FlatNode::Branch2 {
                column,
                end,
                max,
                le,
                gt,
            }) => {
                let col = usize::from(column);
                node = dispatch_branch2(atoms_slice, col, end, max, le, gt)?;
            }
            Some(FlatNode::Table { column, start, len }) => {
                let col = usize::try_from(column).unwrap_or(usize::MAX);
                node = atoms_slice
                    .get(col)
                    .and_then(|&atom| dispatch_table(&compiled.table_pool, start, len, atom))
                    .ok_or(MatchError::BadValue { column: col })?;
            }
            Some(FlatNode::Ranges { column, start, len }) => {
                let col = usize::try_from(column).unwrap_or(usize::MAX);
                node = atoms_slice
                    .get(col)
                    .and_then(|&atom| dispatch_ranges(&compiled.range_pool, start, len, atom))
                    .ok_or(MatchError::BadValue { column: col })?;
            }
            Some(FlatNode::Leaf(_) | FlatNode::Guard { .. }) | None => return Ok(Vec::new()),
        }
    }
}
