use std::collections::{BTreeMap, BTreeSet};

use norn_cert::{
    BoundCertificate, CertBudget, CertGoal, Certificate, LinearInequality, Obligation,
    VerifiedCertificate,
};

mod guard_lowering;
pub mod scaled;
#[cfg(test)]
mod tests;

pub use guard_lowering::{
    AllenRelation, GuardEntailment, GuardLoweringResult, GuardSatResult, add_allen_relation,
    check_guard_entailment, check_guard_satisfiable, check_guards_overlap, lower_guard_conjunction,
};

pub const MAX_OCTAGON_VARS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VarId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bound {
    Finite(i128),
    PosInf,
}

impl Bound {
    #[must_use]
    pub fn saturating_add(self, other: Self) -> Self {
        self.as_finite()
            .zip(other.as_finite())
            .and_then(|(a, b)| sat_add(a, b))
            .map_or(Self::PosInf, Self::Finite)
    }

    #[must_use]
    pub fn half_floor(self) -> Self {
        self.as_finite()
            .map_or(Self::PosInf, |v| Self::Finite(half_floor(v)))
    }

    #[must_use]
    pub fn tighten_even(self) -> Self {
        self.as_finite()
            .map_or(Self::PosInf, |v| Self::Finite(tighten_even_i128(v)))
    }

    #[must_use]
    pub const fn as_finite(self) -> Option<i128> {
        match self {
            Self::Finite(v) => Some(v),
            Self::PosInf => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OctagonConstraint {
    UpperBound {
        var: VarId,
        bound: i128,
    },
    LowerBound {
        var: VarId,
        bound: i128,
    },
    DiffLe {
        lhs: VarId,
        rhs: VarId,
        bound: i128,
    },
    SumLe {
        lhs: VarId,
        rhs: VarId,
        bound: i128,
    },
    NegSumLe {
        lhs: VarId,
        rhs: VarId,
        bound: i128,
    },
    EqualOffset {
        lhs: VarId,
        rhs: VarId,
        offset: i128,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OctagonError {
    VariableBudgetExceeded { limit: usize },
    UnknownVariable(VarId),
    IncompatibleDimensions { lhs: usize, rhs: usize },
}

const INF: i128 = i128::MAX;
const MAX_DIM: usize = MAX_OCTAGON_VARS.saturating_mul(2);
const SMALL_DIM: usize = 32;
const SMALL_VAR_LIMIT: usize = 16;
const SMALL_NAME_BYTES: usize = 64;
const SAFE_LIMIT: u128 = 1_u128 << 124;
const RAW_LOG_COMPACT_LIMIT: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClosureState {
    Bottom,
    Open,
    Closed,
}

#[derive(Clone, Copy)]
enum LatticeOp {
    Join,
    Meet,
    Widen,
}

enum ClosedRef<'a> {
    Borrowed(&'a OctagonDomain),
    Owned(Box<OctagonDomain>),
}

impl ClosedRef<'_> {
    fn get(&self) -> &OctagonDomain {
        match self {
            Self::Borrowed(d) => d,
            Self::Owned(d) => d,
        }
    }
}

#[derive(Debug, Clone)]
enum VarNames {
    Inline {
        buf: [u8; SMALL_NAME_BYTES],
        ends: [u8; SMALL_VAR_LIMIT],
        len: u8,
    },
    Heap {
        buf: Vec<u8>,
        ends: Vec<usize>,
        index: Option<BTreeMap<Box<[u8]>, VarId>>,
    },
}

impl VarNames {
    const fn new() -> Self {
        Self::Inline {
            buf: [0; SMALL_NAME_BYTES],
            ends: [0; SMALL_VAR_LIMIT],
            len: 0,
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Inline { len, .. } => usize::from(*len),
            Self::Heap { ends, .. } => ends.len(),
        }
    }

    fn lookup(&self, name: &str) -> Option<VarId> {
        let needle = name.as_bytes();
        match self {
            Self::Inline { buf, ends, len } => {
                let mut start = 0_usize;
                for (idx, &end_u8) in ends.get(..usize::from(*len))?.iter().enumerate() {
                    let end = usize::from(end_u8);
                    if buf.get(start..end) == Some(needle) {
                        return Some(VarId(idx));
                    }
                    start = end;
                }
                None
            }
            Self::Heap { buf, ends, index } => {
                if let Some(map) = index {
                    return map.get(needle).copied();
                }
                let mut start = 0_usize;
                for (idx, &end) in ends.iter().enumerate() {
                    if buf.get(start..end) == Some(needle) {
                        return Some(VarId(idx));
                    }
                    start = end;
                }
                None
            }
        }
    }

    fn name_bytes(&self, idx: usize) -> Option<&[u8]> {
        match self {
            Self::Inline { buf, ends, len } => {
                if idx >= usize::from(*len) {
                    return None;
                }
                let start = if idx == 0 {
                    0
                } else {
                    usize::from(ends.get(idx.wrapping_sub(1)).copied()?)
                };
                let end = usize::from(ends.get(idx).copied()?);
                buf.get(start..end)
            }
            Self::Heap { buf, ends, .. } => {
                let end = ends.get(idx).copied()?;
                let start = if idx == 0 {
                    0
                } else {
                    ends.get(idx.wrapping_sub(1)).copied()?
                };
                buf.get(start..end)
            }
        }
    }

    fn intern(&mut self, name: &str) -> Result<(VarId, bool), OctagonError> {
        if let Some(id) = self.lookup(name) {
            return Ok((id, false));
        }
        let n = self.len();
        if n >= MAX_OCTAGON_VARS {
            return Err(OctagonError::VariableBudgetExceeded {
                limit: MAX_OCTAGON_VARS,
            });
        }
        let bytes = name.as_bytes();
        if let Self::Inline { buf, ends, len } = self {
            let used = if *len == 0 {
                0
            } else {
                usize::from(ends.get(n.wrapping_sub(1)).copied().unwrap_or(0))
            };
            let new_used = used.saturating_add(bytes.len());
            if n < SMALL_VAR_LIMIT
                && new_used <= SMALL_NAME_BYTES
                && let (Some(dst), Some(end_slot), Ok(end_u8)) = (
                    buf.get_mut(used..new_used),
                    ends.get_mut(n),
                    u8::try_from(new_used),
                )
            {
                dst.copy_from_slice(bytes);
                *end_slot = end_u8;
                *len = len.wrapping_add(1);
                return Ok((VarId(n), true));
            }
            self.promote_to_heap(bytes.len());
        }
        if let Self::Heap { buf, ends, index } = self {
            buf.extend_from_slice(bytes);
            ends.push(buf.len());
            let id = VarId(n);
            if let Some(map) = index {
                map.insert(bytes.into(), id);
            } else if ends.len() > SMALL_VAR_LIMIT {
                *index = Some(build_name_index(buf, ends));
            }
        }
        Ok((VarId(n), true))
    }

    fn promote_to_heap(&mut self, extra_bytes: usize) {
        let Self::Inline { buf, ends, len } = self else {
            return;
        };
        let n = usize::from(*len);
        let used = if n == 0 {
            0
        } else {
            usize::from(ends.get(n.wrapping_sub(1)).copied().unwrap_or(0))
        };
        let mut heap_buf = Vec::with_capacity(used.saturating_add(extra_bytes));
        if let Some(src) = buf.get(..used) {
            heap_buf.extend_from_slice(src);
        }
        let mut heap_ends = Vec::with_capacity(n.saturating_add(1));
        if let Some(src_ends) = ends.get(..n) {
            heap_ends.extend(src_ends.iter().copied().map(usize::from));
        }
        *self = Self::Heap {
            buf: heap_buf,
            ends: heap_ends,
            index: None,
        };
    }
}

impl PartialEq for VarNames {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Inline {
                    buf: b1,
                    ends: e1,
                    len: l1,
                },
                Self::Inline {
                    buf: b2,
                    ends: e2,
                    len: l2,
                },
            ) => {
                if l1 != l2 {
                    return false;
                }
                let n = usize::from(*l1);
                if n == 0 {
                    return true;
                }
                if e1.get(..n) != e2.get(..n) {
                    return false;
                }
                let total = usize::from(e1.get(n.wrapping_sub(1)).copied().unwrap_or(0));
                b1.get(..total) == b2.get(..total)
            }
            (
                Self::Heap {
                    buf: b1, ends: e1, ..
                },
                Self::Heap {
                    buf: b2, ends: e2, ..
                },
            ) => b1 == b2 && e1 == e2,
            (Self::Inline { .. }, Self::Heap { .. }) | (Self::Heap { .. }, Self::Inline { .. }) => {
                let n = self.len();
                if n != other.len() {
                    return false;
                }
                (0..n).all(|idx| self.name_bytes(idx) == other.name_bytes(idx))
            }
        }
    }
}
impl Eq for VarNames {}

fn build_name_index(buf: &[u8], ends: &[usize]) -> BTreeMap<Box<[u8]>, VarId> {
    let mut map = BTreeMap::new();
    let mut start = 0_usize;
    for (idx, &end) in ends.iter().enumerate() {
        if let Some(slice) = buf.get(start..end) {
            map.insert(slice.into(), VarId(idx));
        }
        start = end;
    }
    map
}

#[derive(Debug, Clone)]
struct ExtendedRaw {
    base_matrix: Option<Vec<i128>>,
    compact: Vec<(u8, u8, i32)>,
    wide: Vec<(u8, u8, i128)>,
}

#[derive(Debug, Clone)]
enum RawEdges {
    Empty,
    Compact(Vec<(u8, u8, i32)>),
    Extended(Box<ExtendedRaw>),
    FromCurrentMatrix,
    Materialized(BTreeMap<(u8, u8), i128>),
}

impl RawEdges {
    fn snapshot_if_current(&mut self, current_matrix: &[i128]) {
        if matches!(self, Self::FromCurrentMatrix) {
            *self = Self::Extended(Box::new(ExtendedRaw {
                base_matrix: Some(current_matrix.to_vec()),
                compact: Vec::new(),
                wide: Vec::new(),
            }));
        }
    }

    fn push_canonical(&mut self, r: usize, c: usize, v: i128, current_matrix: &[i128], d: usize) {
        let (Ok(ru), Ok(cu)) = (u8::try_from(r), u8::try_from(c)) else {
            return;
        };
        if matches!(self, Self::FromCurrentMatrix) {
            self.snapshot_if_current(current_matrix);
        }
        match self {
            Self::Empty => {
                if let Ok(v32) = i32::try_from(v) {
                    let mut compact = Vec::with_capacity(32);
                    compact.push((ru, cu, v32));
                    *self = Self::Compact(compact);
                } else {
                    *self = Self::Extended(Box::new(ExtendedRaw {
                        base_matrix: None,
                        compact: Vec::new(),
                        wide: vec![(ru, cu, v)],
                    }));
                }
            }
            Self::Compact(compact) => {
                if let Ok(v32) = i32::try_from(v) {
                    compact.push((ru, cu, v32));
                    if compact.len() > RAW_LOG_COMPACT_LIMIT {
                        let map = self.to_map(current_matrix, d);
                        *self = Self::Materialized(map);
                    }
                } else {
                    let taken = std::mem::take(compact);
                    let mut ext = ExtendedRaw {
                        base_matrix: None,
                        compact: taken,
                        wide: vec![(ru, cu, v)],
                    };
                    if ext.compact.len().saturating_add(ext.wide.len()) > RAW_LOG_COMPACT_LIMIT {
                        let mut map = BTreeMap::new();
                        apply_log_to_map(&mut map, &ext.compact, &ext.wide);
                        *self = Self::Materialized(map);
                    } else {
                        ext.wide.shrink_to_fit();
                        *self = Self::Extended(Box::new(ext));
                    }
                }
            }
            Self::Extended(ext) => {
                if let Ok(v32) = i32::try_from(v) {
                    ext.compact.push((ru, cu, v32));
                } else {
                    ext.wide.push((ru, cu, v));
                }
                if ext.compact.len().saturating_add(ext.wide.len()) > RAW_LOG_COMPACT_LIMIT {
                    let map = self.to_map(current_matrix, d);
                    *self = Self::Materialized(map);
                }
            }
            Self::Materialized(map) => insert_sym_edge(map, ru, cu, v),
            Self::FromCurrentMatrix => {}
        }
    }

    fn to_map(&self, current_matrix: &[i128], d: usize) -> BTreeMap<(u8, u8), i128> {
        match self {
            Self::Empty => BTreeMap::new(),
            Self::Compact(compact) => {
                let mut map = BTreeMap::new();
                apply_log_to_map(&mut map, compact, &[]);
                map
            }
            Self::Extended(ext) => {
                let mut map = ext
                    .base_matrix
                    .as_deref()
                    .map_or_else(BTreeMap::new, |m| raw_from_half(m, d));
                apply_log_to_map(&mut map, &ext.compact, &ext.wide);
                map
            }
            Self::FromCurrentMatrix => raw_from_half(current_matrix, d),
            Self::Materialized(map) => map.clone(),
        }
    }

    fn merge_for_meet(
        &self,
        self_matrix: &[i128],
        other: &Self,
        other_matrix: &[i128],
        d: usize,
    ) -> Self {
        match (self, other) {
            (Self::Empty, _) => other.clone_detached(other_matrix),
            (_, Self::Empty) => self.clone_detached(self_matrix),
            (Self::Compact(c1), Self::Compact(c2))
                if c1.len().saturating_add(c2.len()) <= RAW_LOG_COMPACT_LIMIT =>
            {
                let mut compact = Vec::with_capacity(c1.len().saturating_add(c2.len()));
                compact.extend_from_slice(c1);
                compact.extend_from_slice(c2);
                Self::Compact(compact)
            }
            (
                Self::Compact(_)
                | Self::Extended(_)
                | Self::FromCurrentMatrix
                | Self::Materialized(_),
                Self::Compact(_)
                | Self::Extended(_)
                | Self::FromCurrentMatrix
                | Self::Materialized(_),
            ) => {
                let mut map = self.to_map(self_matrix, d);
                merge_raw_into(&mut map, other, other_matrix, d);
                Self::Materialized(map)
            }
        }
    }

    fn clone_detached(&self, current_matrix: &[i128]) -> Self {
        match self {
            Self::FromCurrentMatrix => Self::Extended(Box::new(ExtendedRaw {
                base_matrix: Some(current_matrix.to_vec()),
                compact: Vec::new(),
                wide: Vec::new(),
            })),
            Self::Empty | Self::Compact(_) | Self::Extended(_) | Self::Materialized(_) => {
                self.clone()
            }
        }
    }
}

fn apply_log_to_map(
    map: &mut BTreeMap<(u8, u8), i128>,
    compact: &[(u8, u8, i32)],
    wide: &[(u8, u8, i128)],
) {
    for &(r, c, v) in compact {
        insert_sym_edge(map, r, c, i128::from(v));
    }
    for &(r, c, v) in wide {
        insert_sym_edge(map, r, c, v);
    }
}

fn merge_raw_into(
    dst: &mut BTreeMap<(u8, u8), i128>,
    src: &RawEdges,
    src_matrix: &[i128],
    d: usize,
) {
    match src {
        RawEdges::Empty => {}
        RawEdges::Compact(compact) => apply_log_to_map(dst, compact, &[]),
        RawEdges::Extended(ext) => {
            if let Some(base_matrix) = &ext.base_matrix {
                merge_half_into_map(dst, base_matrix, d);
            }
            apply_log_to_map(dst, &ext.compact, &ext.wide);
        }
        RawEdges::FromCurrentMatrix => merge_half_into_map(dst, src_matrix, d),
        RawEdges::Materialized(other_map) => {
            for (&k, &v) in other_map {
                dst.entry(k).and_modify(|e| *e = (*e).min(v)).or_insert(v);
            }
        }
    }
}

fn insert_sym_edge(map: &mut BTreeMap<(u8, u8), i128>, r: u8, c: u8, v: i128) {
    map.entry((r, c))
        .and_modify(|e| *e = (*e).min(v))
        .or_insert(v);
    let dr = c ^ 1;
    let dc = r ^ 1;
    if (dr, dc) != (r, c) {
        map.entry((dr, dc))
            .and_modify(|e| *e = (*e).min(v))
            .or_insert(v);
    }
}

fn merge_half_into_map(map: &mut BTreeMap<(u8, u8), i128>, m: &[i128], d: usize) {
    for r in 0..d {
        for c in 0..d {
            if r != c {
                let v = half_get(m, r, c);
                if v < INF
                    && let (Ok(ru), Ok(cu)) = (u8::try_from(r), u8::try_from(c))
                {
                    map.entry((ru, cu))
                        .and_modify(|e| *e = (*e).min(v))
                        .or_insert(v);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct OctagonDomain {
    var_names: VarNames,
    matrix: Vec<i128>,
    raw: RawEdges,
    negative_cycle: Option<Vec<(u8, u8, i128)>>,
    state: ClosureState,
}

impl PartialEq for OctagonDomain {
    fn eq(&self, other: &Self) -> bool {
        self.var_names == other.var_names
            && self.state == other.state
            && self.matrix == other.matrix
    }
}
impl Eq for OctagonDomain {}

impl Default for OctagonDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl OctagonDomain {
    #[must_use]
    pub fn new() -> Self {
        Self {
            var_names: VarNames::new(),
            matrix: Vec::new(),
            raw: RawEdges::Empty,
            negative_cycle: None,
            state: ClosureState::Closed,
        }
    }

    pub fn bottom_with_vars(names: &[&str]) -> Result<Self, OctagonError> {
        let mut d = Self::with_vars(names)?;
        d.mark_bottom();
        Ok(d)
    }

    pub fn with_vars(names: &[&str]) -> Result<Self, OctagonError> {
        let mut var_names = VarNames::new();
        for &name in names {
            let _ = var_names.intern(name)?;
        }
        let n = var_names.len();
        let mut matrix = vec![INF; half_size(n)];
        for v in 0..n {
            init_var_diagonals(&mut matrix, v);
        }
        Ok(Self {
            var_names,
            matrix,
            raw: RawEdges::Empty,
            negative_cycle: None,
            state: ClosureState::Closed,
        })
    }

    #[must_use]
    pub fn var_count(&self) -> usize {
        self.var_names.len()
    }

    #[must_use]
    pub fn lookup_var(&self, name: &str) -> Option<VarId> {
        self.var_names.lookup(name)
    }

    pub fn intern_var(&mut self, name: &str) -> Result<VarId, OctagonError> {
        let (id, inserted) = self.var_names.intern(name)?;
        if !inserted {
            return Ok(id);
        }
        let new_n = self.var_names.len();
        self.matrix.resize(half_size(new_n), INF);
        if self.state != ClosureState::Bottom {
            init_var_diagonals(&mut self.matrix, id.0);
        }
        Ok(id)
    }

    pub fn add_constraint(&mut self, constraint: OctagonConstraint) -> Result<(), OctagonError> {
        self.validate(constraint)?;
        if self.state == ClosureState::Bottom {
            return Ok(());
        }
        let (atomic_edges, atomic_len) = canonical_edges(constraint);
        if atomic_len == 0 {
            return Ok(());
        }
        let d = self.dim();
        for &(r, c, v) in atomic_edges.get(..atomic_len).unwrap_or(&[]) {
            self.raw.push_canonical(r, c, v, &self.matrix, d);
        }
        if self.state == ClosureState::Closed {
            for &(r, c, v) in atomic_edges.get(..atomic_len).unwrap_or(&[]) {
                if !self.incremental_add_edge(r, c, v, d) {
                    return Ok(());
                }
            }
            return Ok(());
        }
        for &(r, c, v) in atomic_edges.get(..atomic_len).unwrap_or(&[]) {
            half_min_set(&mut self.matrix, r, c, v);
        }
        self.state = ClosureState::Open;
        self.close();
        Ok(())
    }

    fn fail_with_negative_cycle(&mut self, d: usize) {
        let cycle = if let RawEdges::Materialized(map) = &self.raw {
            extract_negative_cycle(map, d)
        } else {
            let built = self.raw.to_map(&self.matrix, d);
            let found = extract_negative_cycle(&built, d);
            self.raw = RawEdges::Materialized(built);
            found
        };
        self.negative_cycle = cycle;
        self.state = ClosureState::Bottom;
        self.matrix.fill(INF);
    }

    fn incremental_add_edge(&mut self, a: usize, b: usize, w: i128, d: usize) -> bool {
        if w >= half_get(&self.matrix, a, b) {
            return true;
        }
        let back_edge = half_get(&self.matrix, b, a);
        if sat_add_inf(w, back_edge) < 0 {
            self.fail_with_negative_cycle(d);
            return false;
        }
        let na = a ^ 1;
        if b == na {
            return self.incremental_add_unary(b, w, d);
        }
        let nb = b ^ 1;
        let b_flip = half_get(&self.matrix, b, nb);
        let a_flip = half_get(&self.matrix, na, a);
        if sat_add_inf(sat_add_inf(w, b_flip), sat_add_inf(w, a_flip)) < 0 {
            self.fail_with_negative_cycle(d);
            return false;
        }
        let edge = BinaryEdge {
            na,
            b,
            w,
            w_bb_w: sat_add_inf(sat_add_inf(w, b_flip), w),
            w_aa_w: sat_add_inf(sat_add_inf(w, a_flip), w),
        };
        if d <= SMALL_DIM {
            let mut row_b = [INF; SMALL_DIM];
            let mut rna = [INF; SMALL_DIM];
            self.incremental_add_binary_buf(
                edge,
                d,
                row_b.get_mut(..d).unwrap_or(&mut []),
                rna.get_mut(..d).unwrap_or(&mut []),
            )
        } else {
            let mut row_b = [INF; MAX_DIM];
            let mut rna = [INF; MAX_DIM];
            self.incremental_add_binary_buf(
                edge,
                d,
                row_b.get_mut(..d).unwrap_or(&mut []),
                rna.get_mut(..d).unwrap_or(&mut []),
            )
        }
    }

    fn incremental_add_unary(&mut self, b: usize, w: i128, d: usize) -> bool {
        if d <= SMALL_DIM {
            let mut row_b = [INF; SMALL_DIM];
            self.incremental_add_unary_buf(b, w, d, row_b.get_mut(..d).unwrap_or(&mut []))
        } else {
            let mut row_b = [INF; MAX_DIM];
            self.incremental_add_unary_buf(b, w, d, row_b.get_mut(..d).unwrap_or(&mut []))
        }
    }

    fn incremental_add_unary_buf(
        &mut self,
        b: usize,
        w: i128,
        d: usize,
        row_b: &mut [i128],
    ) -> bool {
        let rb_profile = gather_row(&self.matrix, b, d, row_b);
        if rb_profile.is_safe() && w.unsigned_abs() < SAFE_LIMIT {
            let hw = half_floor(w);
            let mut changed = [0_u8; MAX_DIM];
            let mut changed_len = 0_usize;
            for i in 0..d {
                let ca = row_b.get(i ^ 1).copied().unwrap_or(INF);
                if ca == INF {
                    continue;
                }
                let new_diag = ca.wrapping_add(hw) << 1;
                let diag_idx = row_offset(i).wrapping_add(i ^ 1);
                if let Some(slot) = self.matrix.get_mut(diag_idx)
                    && new_diag < *slot
                {
                    *slot = new_diag;
                    if let (Some(dst), Ok(iu)) = (changed.get_mut(changed_len), u8::try_from(i)) {
                        *dst = iu;
                        changed_len = changed_len.wrapping_add(1);
                    }
                }
            }
            if changed_len == 0 {
                self.state = ClosureState::Closed;
                return true;
            }
            return self.strong_close_changed(changed.get(..changed_len).unwrap_or(&[]), d);
        }
        let mut changed = [0_u8; MAX_DIM];
        let mut changed_len = 0_usize;
        for i in 0..d {
            let ca = row_b.get(i ^ 1).copied().unwrap_or(INF);
            let ca_w = sat_add_inf(ca, w);
            if ca_w == INF {
                continue;
            }
            let eff_len = row_eff_len(i);
            let off = row_offset(i);
            let Some(row_slice) = self.matrix.get_mut(off..off.wrapping_add(eff_len)) else {
                continue;
            };
            let prev_diag = row_slice.last().copied().unwrap_or(INF);
            let rb_slice = row_b.get(..eff_len).unwrap_or(&[]);
            update_row_one(row_slice, rb_slice, ca_w, rb_profile);
            record_tightened_diag(row_slice, prev_diag, i, &mut changed, &mut changed_len);
        }
        if changed_len == 0 {
            self.state = ClosureState::Closed;
            return true;
        }
        self.strong_close_changed(changed.get(..changed_len).unwrap_or(&[]), d)
    }

    fn incremental_add_binary_buf(
        &mut self,
        edge: BinaryEdge,
        d: usize,
        row_b: &mut [i128],
        rna: &mut [i128],
    ) -> bool {
        let rb_profile = gather_row(&self.matrix, edge.b, d, row_b);
        let rna_profile = gather_row(&self.matrix, edge.na, d, rna);
        let mut changed = [0_u8; MAX_DIM];
        let mut changed_len = 0_usize;
        for i in 0..d {
            let ca = rna.get(i ^ 1).copied().unwrap_or(INF);
            let cnb = row_b.get(i ^ 1).copied().unwrap_or(INF);
            let p_rb = sat_add_inf(ca, edge.w).min(sat_add_inf(cnb, edge.w_aa_w));
            let p_rna = sat_add_inf(cnb, edge.w).min(sat_add_inf(ca, edge.w_bb_w));
            if p_rb == INF && p_rna == INF {
                continue;
            }
            let eff_len = row_eff_len(i);
            let off = row_offset(i);
            let Some(row_slice) = self.matrix.get_mut(off..off.wrapping_add(eff_len)) else {
                continue;
            };
            let prev_diag = row_slice.last().copied().unwrap_or(INF);
            let rb_slice = row_b.get(..eff_len).unwrap_or(&[]);
            let rna_slice = rna.get(..eff_len).unwrap_or(&[]);
            update_row_two(
                row_slice,
                rb_slice,
                rna_slice,
                p_rb,
                p_rna,
                (rb_profile, rna_profile),
            );
            record_tightened_diag(row_slice, prev_diag, i, &mut changed, &mut changed_len);
        }
        if changed_len == 0 {
            self.state = ClosureState::Closed;
            return true;
        }
        self.strong_close_changed(changed.get(..changed_len).unwrap_or(&[]), d)
    }

    fn strong_close_changed(&mut self, changed: &[u8], d: usize) -> bool {
        for &idx in changed {
            let u = usize::from(idx);
            let lo = half_get_diag(&self.matrix, u);
            let hi = half_get_diag(&self.matrix, u ^ 1);
            if lo < INF && hi < INF && sat_add_inf(half_floor(lo), half_floor(hi)) < 0 {
                self.mark_bottom();
                return false;
            }
        }
        if d <= SMALL_DIM {
            let mut hf = [INF; SMALL_DIM];
            let mut ht = [INF; SMALL_DIM];
            self.apply_strong_close_changed(
                changed,
                d,
                hf.get_mut(..d).unwrap_or(&mut []),
                ht.get_mut(..d).unwrap_or(&mut []),
            );
        } else {
            let mut hf = [INF; MAX_DIM];
            let mut ht = [INF; MAX_DIM];
            self.apply_strong_close_changed(
                changed,
                d,
                hf.get_mut(..d).unwrap_or(&mut []),
                ht.get_mut(..d).unwrap_or(&mut []),
            );
        }
        self.state = ClosureState::Closed;
        true
    }

    fn apply_strong_close_changed(
        &mut self,
        changed: &[u8],
        d: usize,
        hf: &mut [i128],
        ht: &mut [i128],
    ) {
        let diag_profile = gather_half_diags(&self.matrix, d, hf, ht);
        let all_safe = diag_profile.is_safe();
        for &idx in changed {
            let u = usize::from(idx);
            let hu = hf.get(u).copied().unwrap_or(INF);
            if hu == INF {
                continue;
            }
            let eff_len = row_eff_len(u);
            let off = row_offset(u);
            if let (Some(row), Some(ht_slice)) = (
                self.matrix.get_mut(off..off.wrapping_add(eff_len)),
                ht.get(..eff_len),
            ) {
                update_row_one(row, ht_slice, hu, diag_profile);
            }
            let col = u ^ 1;
            let start_r = (u >> 1).wrapping_add(1) << 1;
            let mut r_off = row_offset(start_r);
            let mut r = start_r;
            for &hr in hf.get(start_r..d).unwrap_or(&[]) {
                if hr < INF {
                    let cand = if all_safe {
                        hu.wrapping_add(hr)
                    } else {
                        sat_add_inf(hu, hr)
                    };
                    if let Some(dst) = self.matrix.get_mut(r_off.wrapping_add(col))
                        && cand < *dst
                    {
                        *dst = cand;
                    }
                }
                r_off = r_off.wrapping_add((r >> 1).wrapping_add(1) << 1);
                r = r.wrapping_add(1);
            }
        }
    }

    fn as_closed(&self) -> ClosedRef<'_> {
        if self.state == ClosureState::Open {
            ClosedRef::Owned(Box::new(self.closed()))
        } else {
            ClosedRef::Borrowed(self)
        }
    }

    #[must_use]
    pub fn is_satisfiable(&self) -> bool {
        match self.state {
            ClosureState::Bottom => false,
            ClosureState::Closed => true,
            ClosureState::Open => self.closed().state != ClosureState::Bottom,
        }
    }

    #[must_use]
    pub fn closed(&self) -> Self {
        let mut copy = self.clone();
        copy.close();
        copy
    }

    #[must_use]
    pub fn entails(&self, constraint: OctagonConstraint) -> bool {
        if self.validate(constraint).is_err() {
            return false;
        }
        let closed_ref = self.as_closed();
        let closed = closed_ref.get();
        if closed.state == ClosureState::Bottom {
            return true;
        }
        match constraint {
            OctagonConstraint::UpperBound { var, bound } => match bound.checked_mul(2) {
                Some(lim) => edge_entails_canon(&closed.matrix, neg(var), pos(var), lim),
                None => bound > 0,
            },
            OctagonConstraint::LowerBound { var, bound } => {
                match bound.checked_neg().and_then(|v| v.checked_mul(2)) {
                    Some(lim) => edge_entails_canon(&closed.matrix, pos(var), neg(var), lim),
                    None => bound < 0,
                }
            }
            OctagonConstraint::DiffLe { lhs, rhs, bound } => {
                edge_entails(&closed.matrix, pos(rhs), pos(lhs), bound)
            }
            OctagonConstraint::SumLe { lhs, rhs, bound } => {
                edge_entails(&closed.matrix, neg(lhs), pos(rhs), bound)
            }
            OctagonConstraint::NegSumLe { lhs, rhs, bound } => {
                edge_entails(&closed.matrix, pos(lhs), neg(rhs), bound)
            }
            OctagonConstraint::EqualOffset { lhs, rhs, offset } => {
                let Some(rev) = offset.checked_neg() else {
                    return false;
                };
                edge_entails(&closed.matrix, pos(rhs), pos(lhs), offset)
                    && edge_entails(&closed.matrix, pos(lhs), pos(rhs), rev)
            }
        }
    }

    #[must_use]
    pub fn lower_bound(&self, var: VarId) -> Option<i128> {
        self.pair_bound(var, var, pos(var), neg(var))
            .map(half_floor)
            .and_then(i128::checked_neg)
    }

    #[must_use]
    pub fn upper_bound(&self, var: VarId) -> Option<i128> {
        self.pair_bound(var, var, neg(var), pos(var))
            .map(half_floor)
    }

    #[must_use]
    pub fn difference_upper_bound(&self, lhs: VarId, rhs: VarId) -> Option<i128> {
        self.pair_bound(lhs, rhs, pos(rhs), pos(lhs))
    }

    #[must_use]
    pub fn sum_upper_bound(&self, lhs: VarId, rhs: VarId) -> Option<i128> {
        self.pair_bound(lhs, rhs, neg(lhs), pos(rhs))
    }

    #[must_use]
    pub fn neg_sum_upper_bound(&self, lhs: VarId, rhs: VarId) -> Option<i128> {
        self.pair_bound(lhs, rhs, pos(lhs), neg(rhs))
    }

    fn pair_bound(&self, lhs: VarId, rhs: VarId, row: usize, col: usize) -> Option<i128> {
        let count = self.var_names.len();
        if lhs.0 >= count || rhs.0 >= count {
            return None;
        }
        let closed_ref = self.as_closed();
        let closed = closed_ref.get();
        if closed.state == ClosureState::Bottom {
            return None;
        }
        let val = half_get(&closed.matrix, row, col);
        (val < INF).then_some(val)
    }

    fn combine(&self, other: &Self, op: LatticeOp) -> Result<Self, OctagonError> {
        if self.var_names != other.var_names {
            return Err(OctagonError::IncompatibleDimensions {
                lhs: self.var_names.len(),
                rhs: other.var_names.len(),
            });
        }
        let (sb, ob) = (
            self.state == ClosureState::Bottom,
            other.state == ClosureState::Bottom,
        );
        match (op, sb, ob) {
            (LatticeOp::Join, true, _) => return Ok(other.closed()),
            (LatticeOp::Join, _, true) => return Ok(self.closed()),
            (LatticeOp::Meet, true, _) | (LatticeOp::Widen, _, true) => return Ok(self.clone()),
            (LatticeOp::Meet, _, true) | (LatticeOp::Widen, true, false) => {
                return Ok(other.clone());
            }
            (_, false, false) => {}
        }
        let d = self.dim();
        let (matrix, raw, state, close) = match op {
            LatticeOp::Join => {
                let (l_ref, r_ref) = (self.as_closed(), other.as_closed());
                let (l, r) = (l_ref.get(), r_ref.get());
                if l.state == ClosureState::Bottom {
                    return Ok(r.clone());
                }
                if r.state == ClosureState::Bottom {
                    return Ok(l.clone());
                }
                let m: Vec<i128> = l
                    .matrix
                    .iter()
                    .zip(&r.matrix)
                    .map(|(&a, &b)| if a == INF || b == INF { INF } else { a.max(b) })
                    .collect();
                (m, RawEdges::FromCurrentMatrix, ClosureState::Closed, false)
            }
            LatticeOp::Meet => {
                let m: Vec<i128> = self
                    .matrix
                    .iter()
                    .zip(&other.matrix)
                    .map(|(&a, &b)| a.min(b))
                    .collect();
                let raw = self
                    .raw
                    .merge_for_meet(&self.matrix, &other.raw, &other.matrix, d);
                (m, raw, ClosureState::Open, true)
            }
            LatticeOp::Widen => {
                let nc_ref = other.as_closed();
                let nc = nc_ref.get();
                if nc.state == ClosureState::Bottom {
                    return Ok(self.clone());
                }
                let m: Vec<i128> = self
                    .matrix
                    .iter()
                    .zip(&nc.matrix)
                    .map(|(&o, &n)| if o < INF && n <= o { o } else { INF })
                    .collect();
                (m, RawEdges::FromCurrentMatrix, ClosureState::Open, false)
            }
        };
        let mut out = Self {
            var_names: self.var_names.clone(),
            matrix,
            raw,
            negative_cycle: None,
            state,
        };
        if close {
            out.close();
        }
        Ok(out)
    }

    pub fn join(&self, other: &Self) -> Result<Self, OctagonError> {
        self.combine(other, LatticeOp::Join)
    }

    pub fn meet(&self, other: &Self) -> Result<Self, OctagonError> {
        self.combine(other, LatticeOp::Meet)
    }

    pub fn widen(&self, next: &Self) -> Result<Self, OctagonError> {
        self.combine(next, LatticeOp::Widen)
    }

    pub fn widened_fixpoint(
        &self,
        max_steps: usize,
        mut transfer: impl FnMut(&Self) -> Result<Self, OctagonError>,
    ) -> Result<Option<Self>, OctagonError> {
        let mut cur = self.clone();
        for _ in 0..max_steps {
            let joined = cur.join(&transfer(&cur)?)?;
            if joined.semantically_eq(&cur) {
                return Ok(Some(cur));
            }
            cur = cur.widen(&joined)?;
        }
        Ok(None)
    }

    #[must_use]
    pub fn semantically_eq(&self, other: &Self) -> bool {
        if self.var_names != other.var_names {
            return false;
        }
        let (l_ref, r_ref) = (self.as_closed(), other.as_closed());
        let (l, r) = (l_ref.get(), r_ref.get());
        (l.state == ClosureState::Bottom && r.state == ClosureState::Bottom)
            || (l.state != ClosureState::Bottom
                && r.state != ClosureState::Bottom
                && l.matrix == r.matrix)
    }

    #[must_use]
    pub fn farkas_certificate(&self) -> Option<(Obligation, Certificate)> {
        if self.state == ClosureState::Open {
            return self.closed().farkas_certificate();
        }
        let (cycle, n) = (self.negative_cycle.as_deref()?, self.var_names.len());
        let variables = u32::try_from(n).ok()?;
        let (mut cset, mut sum) = (BTreeSet::new(), 0_i128);
        for &(u, v, w) in cycle {
            let _ = i64::try_from(w).ok()?;
            sum = sum.checked_add(w)?;
            if !cset.insert((u, v)) {
                return None;
            }
        }
        if sum >= 0 {
            return None;
        }
        let owned_map;
        let raw_map = if let RawEdges::Materialized(map) = &self.raw {
            map
        } else {
            owned_map = self.raw.to_map(&self.matrix, self.dim());
            &owned_map
        };
        let (mut rows, mut mults, mut hits) = (Vec::new(), Vec::new(), 0_usize);
        for (&(r, c), &val) in raw_map {
            let Ok(w) = i64::try_from(val) else { continue };
            let hit = super::has_in(&cset, &(r, c));
            hits = hits.saturating_add(usize::from(hit));
            rows.push(row_for_edge(n, r, c, w));
            mults.push(if hit { "1" } else { "0" }.to_owned());
        }
        if hits != cycle.len() {
            return None;
        }
        if rows.len() > usize::try_from(CertBudget::default().hypotheses).unwrap_or(4096) {
            rows = cycle
                .iter()
                .map(|&(u, v, w)| Some(row_for_edge(n, u, v, i64::try_from(w).ok()?)))
                .collect::<Option<_>>()?;
            mults = vec!["1".to_owned(); cycle.len()];
        }
        Some((
            Obligation::LinearInfeasible {
                variables,
                inequalities: rows,
            },
            Certificate::FarkasLra { multipliers: mults },
        ))
    }

    #[must_use]
    pub fn verify_farkas_certificate(
        &self,
        definition_digest: [u8; 32],
        frame_assumptions_digest: [u8; 32],
        semantics_version: u32,
        arithmetic_scale: u32,
    ) -> Option<VerifiedCertificate> {
        let (ob, certificate) = self.farkas_certificate()?;
        let goal = CertGoal::new(
            definition_digest,
            frame_assumptions_digest,
            semantics_version,
            arithmetic_scale,
            ob,
        );
        let bound = BoundCertificate {
            binding: goal.binding(),
            certificate,
        };
        norn_cert::verify(&goal, &bound, &CertBudget::default()).ok()
    }

    pub fn close(&mut self) {
        if self.state != ClosureState::Open {
            return;
        }
        let n = self.var_names.len();
        let d = self.dim();
        if d == 0 {
            self.state = ClosureState::Closed;
            return;
        }
        self.raw.snapshot_if_current(&self.matrix);
        if !fw_close_half(&mut self.matrix, n) {
            self.fail_with_negative_cycle(d);
            return;
        }
        let _ = self.tighten_and_strong_close(d);
    }

    fn tighten_and_strong_close(&mut self, d: usize) -> bool {
        let n = self.var_names.len();
        for v in 0..n {
            init_var_diagonals(&mut self.matrix, v);
        }
        for i in 0..d {
            let diag_idx = row_offset(i).wrapping_add(i ^ 1);
            if let Some(slot) = self.matrix.get_mut(diag_idx)
                && *slot < INF
            {
                *slot = tighten_even_i128(*slot);
            }
        }
        for i in 0..n {
            let (p, ng) = (pos(VarId(i)), neg(VarId(i)));
            let lo = half_get_diag(&self.matrix, p);
            let hi = half_get_diag(&self.matrix, ng);
            if lo < INF && hi < INF && sat_add_inf(half_floor(lo), half_floor(hi)) < 0 {
                self.mark_bottom();
                return false;
            }
        }
        if d <= SMALL_DIM {
            let mut hf = [INF; SMALL_DIM];
            let mut ht = [INF; SMALL_DIM];
            self.apply_full_strong_close(
                d,
                hf.get_mut(..d).unwrap_or(&mut []),
                ht.get_mut(..d).unwrap_or(&mut []),
            );
        } else {
            let mut hf = [INF; MAX_DIM];
            let mut ht = [INF; MAX_DIM];
            self.apply_full_strong_close(
                d,
                hf.get_mut(..d).unwrap_or(&mut []),
                ht.get_mut(..d).unwrap_or(&mut []),
            );
        }
        self.state = ClosureState::Closed;
        true
    }

    fn apply_full_strong_close(&mut self, d: usize, hf: &mut [i128], ht: &mut [i128]) {
        let diag_profile = gather_half_diags(&self.matrix, d, hf, ht);
        for (a, &ha) in hf.iter().enumerate().take(d) {
            if ha == INF {
                continue;
            }
            let eff_len = row_eff_len(a);
            let off = row_offset(a);
            if let (Some(row), Some(ht_slice)) = (
                self.matrix.get_mut(off..off.wrapping_add(eff_len)),
                ht.get(..eff_len),
            ) {
                update_row_one(row, ht_slice, ha, diag_profile);
            }
        }
    }

    fn dim(&self) -> usize {
        self.var_names.len().wrapping_mul(2)
    }

    pub(super) fn mark_bottom(&mut self) {
        self.state = ClosureState::Bottom;
        self.negative_cycle = None;
        self.matrix.fill(INF);
    }

    fn validate(&self, c: OctagonConstraint) -> Result<(), OctagonError> {
        let n = self.var_names.len();
        let ok = |v: VarId| {
            (v.0 < n)
                .then_some(())
                .ok_or(OctagonError::UnknownVariable(v))
        };
        match c {
            OctagonConstraint::UpperBound { var, .. }
            | OctagonConstraint::LowerBound { var, .. } => ok(var),
            OctagonConstraint::DiffLe { lhs, rhs, .. }
            | OctagonConstraint::SumLe { lhs, rhs, .. }
            | OctagonConstraint::NegSumLe { lhs, rhs, .. }
            | OctagonConstraint::EqualOffset { lhs, rhs, .. } => {
                ok(lhs)?;
                ok(rhs)
            }
        }
    }
}

#[derive(Clone, Copy)]
struct BinaryEdge {
    na: usize,
    b: usize,
    w: i128,
    w_bb_w: i128,
    w_aa_w: i128,
}

#[derive(Clone, Copy)]
enum RowProfile {
    DenseSafe,
    SparseSafe,
    General,
}

impl RowProfile {
    #[inline]
    const fn is_safe(self) -> bool {
        matches!(self, Self::DenseSafe | Self::SparseSafe)
    }

    #[inline]
    const fn is_dense_safe(self) -> bool {
        matches!(self, Self::DenseSafe)
    }
}

#[inline]
fn record_tightened_diag(
    row_slice: &mut [i128],
    prev_diag: i128,
    i: usize,
    changed: &mut [u8; MAX_DIM],
    changed_len: &mut usize,
) {
    if let Some(last) = row_slice.last_mut()
        && *last < prev_diag
    {
        *last = tighten_even_i128(*last);
        if let (Some(slot), Ok(iu)) = (changed.get_mut(*changed_len), u8::try_from(i)) {
            *slot = iu;
            *changed_len = changed_len.wrapping_add(1);
        }
    }
}

#[inline]
fn update_row_one(row: &mut [i128], src: &[i128], bias: i128, profile: RowProfile) {
    if profile.is_dense_safe() && bias.unsigned_abs() < SAFE_LIMIT {
        for (dst, &v) in row.iter_mut().zip(src) {
            let cand = bias.wrapping_add(v);
            if cand < *dst {
                *dst = cand;
            }
        }
    } else if profile.is_safe() && bias.unsigned_abs() < SAFE_LIMIT {
        for (dst, &v) in row.iter_mut().zip(src) {
            if v < INF {
                let cand = bias.wrapping_add(v);
                if cand < *dst {
                    *dst = cand;
                }
            }
        }
    } else {
        for (dst, &v) in row.iter_mut().zip(src) {
            let cand = sat_add_inf(bias, v);
            if cand < *dst {
                *dst = cand;
            }
        }
    }
}

#[inline]
fn update_row_two(
    row: &mut [i128],
    src_a: &[i128],
    src_b: &[i128],
    bias_a: i128,
    bias_b: i128,
    profiles: (RowProfile, RowProfile),
) {
    let (prof_a, prof_b) = profiles;
    if bias_b == INF {
        update_row_one(row, src_a, bias_a, prof_a);
        return;
    }
    if bias_a == INF {
        update_row_one(row, src_b, bias_b, prof_b);
        return;
    }
    let both_safe = prof_a.is_safe()
        && prof_b.is_safe()
        && bias_a.unsigned_abs() < SAFE_LIMIT
        && bias_b.unsigned_abs() < SAFE_LIMIT;
    if both_safe && prof_a.is_dense_safe() && prof_b.is_dense_safe() {
        for ((dst, &va), &vb) in row.iter_mut().zip(src_a).zip(src_b) {
            let cand = bias_a.wrapping_add(va).min(bias_b.wrapping_add(vb));
            if cand < *dst {
                *dst = cand;
            }
        }
    } else if both_safe {
        for ((dst, &va), &vb) in row.iter_mut().zip(src_a).zip(src_b) {
            let c1 = if va < INF {
                bias_a.wrapping_add(va)
            } else {
                INF
            };
            let c2 = if vb < INF {
                bias_b.wrapping_add(vb)
            } else {
                INF
            };
            let cand = c1.min(c2);
            if cand < *dst {
                *dst = cand;
            }
        }
    } else {
        for ((dst, &va), &vb) in row.iter_mut().zip(src_a).zip(src_b) {
            let cand = sat_add_inf(bias_a, va).min(sat_add_inf(bias_b, vb));
            if cand < *dst {
                *dst = cand;
            }
        }
    }
}

fn gather_row(matrix: &[i128], r: usize, d: usize, out: &mut [i128]) -> RowProfile {
    let split = ((r >> 1).wrapping_add(1) << 1).min(d);
    let r_off = row_offset(r);
    if let (Some(dst), Some(src)) = (
        out.get_mut(..split),
        matrix.get(r_off..r_off.wrapping_add(split)),
    ) {
        dst.copy_from_slice(src);
    }
    let col = r ^ 1;
    let mut k = split;
    let mut off_even = row_offset(split);
    while k < d {
        let len = (k >> 1).wrapping_add(1) << 1;
        let off_odd = off_even.wrapping_add(len);
        let v_even = matrix
            .get(off_odd.wrapping_add(col))
            .copied()
            .unwrap_or(INF);
        let v_odd = matrix
            .get(off_even.wrapping_add(col))
            .copied()
            .unwrap_or(INF);
        if let Some(slot) = out.get_mut(k) {
            *slot = v_even;
        }
        if let Some(slot) = out.get_mut(k.wrapping_add(1)) {
            *slot = v_odd;
        }
        off_even = off_odd.wrapping_add(len);
        k = k.wrapping_add(2);
    }
    let mut all_finite = true;
    let mut all_safe = true;
    for &v in out.get(..d).unwrap_or(&[]) {
        if v == INF {
            all_finite = false;
        } else if v.unsigned_abs() >= SAFE_LIMIT {
            all_safe = false;
        }
    }
    if !all_safe {
        RowProfile::General
    } else if all_finite {
        RowProfile::DenseSafe
    } else {
        RowProfile::SparseSafe
    }
}

fn gather_half_diags(matrix: &[i128], d: usize, hf: &mut [i128], ht: &mut [i128]) -> RowProfile {
    let mut all_finite = true;
    let mut all_safe = true;
    let mut off = 0_usize;
    for i in 0..d {
        let v = matrix.get(off.wrapping_add(i ^ 1)).copied().unwrap_or(INF);
        let h = if v < INF {
            let f = half_floor(v);
            if f.unsigned_abs() >= SAFE_LIMIT {
                all_safe = false;
            }
            f
        } else {
            all_finite = false;
            INF
        };
        if let Some(slot) = hf.get_mut(i) {
            *slot = h;
        }
        if let Some(slot) = ht.get_mut(i ^ 1) {
            *slot = h;
        }
        off = off.wrapping_add((i >> 1).wrapping_add(1) << 1);
    }
    if !all_safe {
        RowProfile::General
    } else if all_finite {
        RowProfile::DenseSafe
    } else {
        RowProfile::SparseSafe
    }
}

pub(in crate::formal) fn constraint_for_le(
    domain: &mut OctagonDomain,
    terms: &[(&str, i8)],
    bound: i128,
) -> Result<Option<OctagonConstraint>, OctagonError> {
    match terms {
        [(a, 1)] => Ok(Some(OctagonConstraint::UpperBound {
            var: domain.intern_var(a)?,
            bound,
        })),
        [(a, -1)] => {
            let var = domain.intern_var(a)?;
            Ok(bound
                .checked_neg()
                .map(|b| OctagonConstraint::LowerBound { var, bound: b }))
        }
        [(a, ca), (b, cb)] => {
            let (lhs, rhs) = (domain.intern_var(a)?, domain.intern_var(b)?);
            Ok(match (ca, cb) {
                (1, 1) => Some(OctagonConstraint::SumLe { lhs, rhs, bound }),
                (-1, -1) => Some(OctagonConstraint::NegSumLe { lhs, rhs, bound }),
                (1, -1) => Some(OctagonConstraint::DiffLe { lhs, rhs, bound }),
                (-1, 1) => Some(OctagonConstraint::DiffLe {
                    lhs: rhs,
                    rhs: lhs,
                    bound,
                }),
                _ => None,
            })
        }
        _ => Ok(None),
    }
}

fn canonical_edges(c: OctagonConstraint) -> ([(usize, usize, i128); 2], usize) {
    let empty = [(0, 0, INF); 2];
    match c {
        OctagonConstraint::UpperBound { var, bound } => {
            if let Some(w) = bound.checked_mul(2)
                && w < INF
            {
                return ([(neg(var), pos(var), w), (0, 0, INF)], 1);
            }
            (empty, 0)
        }
        OctagonConstraint::LowerBound { var, bound } => {
            if let Some(w) = bound.checked_neg().and_then(|v| v.checked_mul(2))
                && w < INF
            {
                return ([(pos(var), neg(var), w), (0, 0, INF)], 1);
            }
            (empty, 0)
        }
        OctagonConstraint::DiffLe { lhs, rhs, bound } => {
            if bound < INF {
                let (cr, cc) = canon(pos(rhs), pos(lhs));
                return ([(cr, cc, bound), (0, 0, INF)], 1);
            }
            (empty, 0)
        }
        OctagonConstraint::SumLe { lhs, rhs, bound } => {
            if bound < INF {
                let (cr, cc) = canon(neg(lhs), pos(rhs));
                return ([(cr, cc, bound), (0, 0, INF)], 1);
            }
            (empty, 0)
        }
        OctagonConstraint::NegSumLe { lhs, rhs, bound } => {
            if bound < INF {
                let (cr, cc) = canon(pos(lhs), neg(rhs));
                return ([(cr, cc, bound), (0, 0, INF)], 1);
            }
            (empty, 0)
        }
        OctagonConstraint::EqualOffset { lhs, rhs, offset } => {
            if lhs == rhs {
                let w = offset.checked_neg().map_or(offset, |rev| offset.min(rev));
                if w < INF {
                    return ([(pos(lhs), pos(lhs), w), (0, 0, INF)], 1);
                }
                return (empty, 0);
            }
            let mut out = empty;
            let mut len = 0_usize;
            if offset < INF {
                let (cr, cc) = canon(pos(rhs), pos(lhs));
                if let Some(slot) = out.get_mut(len) {
                    *slot = (cr, cc, offset);
                    len = len.wrapping_add(1);
                }
            }
            if let Some(rev) = offset.checked_neg()
                && rev < INF
            {
                let (cr, cc) = canon(pos(lhs), pos(rhs));
                if let Some(slot) = out.get_mut(len) {
                    *slot = (cr, cc, rev);
                    len = len.wrapping_add(1);
                }
            }
            (out, len)
        }
    }
}

fn fw_close_half(dist: &mut [i128], n: usize) -> bool {
    let d = n.wrapping_mul(2);
    for v in 0..n {
        if half_get(dist, v.wrapping_mul(2), v.wrapping_mul(2)) < 0 {
            return false;
        }
    }
    if d <= SMALL_DIM {
        let mut row0 = [INF; SMALL_DIM];
        let mut row1 = [INF; SMALL_DIM];
        fw_close_half_buf(
            dist,
            n,
            d,
            row0.get_mut(..d).unwrap_or(&mut []),
            row1.get_mut(..d).unwrap_or(&mut []),
        )
    } else {
        let mut row0 = [INF; MAX_DIM];
        let mut row1 = [INF; MAX_DIM];
        fw_close_half_buf(
            dist,
            n,
            d,
            row0.get_mut(..d).unwrap_or(&mut []),
            row1.get_mut(..d).unwrap_or(&mut []),
        )
    }
}

fn fw_close_half_buf(
    dist: &mut [i128],
    n: usize,
    d: usize,
    row0: &mut [i128],
    row1: &mut [i128],
) -> bool {
    for v in 0..n {
        let k0 = v.wrapping_mul(2);
        let k1 = k0.wrapping_add(1);
        let d01 = half_get_diag(dist, k0);
        let d10 = half_get_diag(dist, k1);
        if sat_add_inf(d01, d10) < 0 {
            return false;
        }
        let r0_profile = gather_row(dist, k0, d, row0);
        let r1_profile = gather_row(dist, k1, d, row1);
        for i in 0..d {
            let c0 = row1.get(i ^ 1).copied().unwrap_or(INF);
            let r0 = row0.get(i).copied().unwrap_or(INF);
            if sat_add_inf(c0, r0) < 0 {
                return false;
            }
        }
        let profiles = (r0_profile, r1_profile);
        for i in 0..d {
            let c0 = row1.get(i ^ 1).copied().unwrap_or(INF);
            let c1 = row0.get(i ^ 1).copied().unwrap_or(INF);
            let p_r0 = c0.min(sat_add_inf(c1, d10));
            let p_r1 = c1.min(sat_add_inf(c0, d01));
            if p_r0 == INF && p_r1 == INF {
                continue;
            }
            let eff_len = row_eff_len(i);
            let off = row_offset(i);
            if let Some(row_slice) = dist.get_mut(off..off.wrapping_add(eff_len)) {
                update_row_two(
                    row_slice,
                    row0.get(..eff_len).unwrap_or(&[]),
                    row1.get(..eff_len).unwrap_or(&[]),
                    p_r0,
                    p_r1,
                    profiles,
                );
            }
        }
    }
    true
}

fn extract_negative_cycle(raw: &BTreeMap<(u8, u8), i128>, d: usize) -> Option<Vec<(u8, u8, i128)>> {
    let (mut dist, mut pred, mut last) = (vec![0_i128; d], vec![None::<(u8, i128)>; d], None);
    for step in 0..d {
        let mut changed = false;
        for (&(u, v), &w) in raw {
            let (ui, vi) = (usize::from(u), usize::from(v));
            if let (Some(&du), Some(&dv)) = (dist.get(ui), dist.get(vi))
                && let Some(cand) = sat_add(du, w)
                && cand < dv
            {
                if let Some(s) = dist.get_mut(vi) {
                    *s = cand;
                }
                if let Some(s) = pred.get_mut(vi) {
                    *s = Some((u, w));
                }
                changed = true;
                if step.saturating_add(1) == d {
                    last = Some(v);
                }
            }
        }
        if !changed {
            return None;
        }
    }
    let mut cur = last?;
    for _ in 0..d {
        cur = pred.get(usize::from(cur)).copied().flatten()?.0;
    }
    let (mut cycle, mut seen, mut node) = (Vec::new(), vec![false; d], cur);
    while !seen.get(usize::from(node)).copied().unwrap_or(true) {
        if let Some(s) = seen.get_mut(usize::from(node)) {
            *s = true;
        }
        let (p, w) = pred.get(usize::from(node)).copied().flatten()?;
        cycle.push((p, node, w));
        node = p;
        if node == cur {
            cycle.reverse();
            return Some(cycle);
        }
    }
    None
}

fn raw_from_half(m: &[i128], d: usize) -> BTreeMap<(u8, u8), i128> {
    let mut raw = BTreeMap::new();
    merge_half_into_map(&mut raw, m, d);
    raw
}

fn row_for_edge(n: usize, r: u8, c: u8, w: i64) -> LinearInequality {
    let mut coefficients = vec![0_i64; n];
    for (idx, sign) in [(r, 1_i64), (c, -1_i64)] {
        if let Some(slot) = coefficients.get_mut(usize::from(idx >> 1)) {
            *slot = slot.saturating_add(if idx & 1 == 0 {
                sign
            } else {
                sign.saturating_neg()
            });
        }
    }
    LinearInequality {
        coefficients,
        constant: w,
    }
}

fn sat_add(a: i128, b: i128) -> Option<i128> {
    a.checked_add(b).or_else(|| (a <= 0).then_some(i128::MIN))
}

#[inline]
fn sat_add_inf(a: i128, b: i128) -> i128 {
    if a == INF || b == INF {
        return INF;
    }
    match a.checked_add(b) {
        Some(v) if v < INF => v,
        Some(_) => INF,
        None => {
            if a <= 0 {
                i128::MIN
            } else {
                INF
            }
        }
    }
}

#[inline]
const fn half_floor(v: i128) -> i128 {
    v >> 1
}

#[inline]
const fn tighten_even_i128(v: i128) -> i128 {
    v & !1_i128
}

#[inline]
const fn pos(v: VarId) -> usize {
    v.0.wrapping_mul(2)
}

#[inline]
const fn neg(v: VarId) -> usize {
    v.0.wrapping_mul(2).wrapping_add(1)
}

#[inline]
const fn half_size(n: usize) -> usize {
    n.wrapping_mul(n.wrapping_add(1)).wrapping_mul(2)
}

#[inline]
const fn row_offset(i: usize) -> usize {
    let k = i >> 1;
    let half_row = k.wrapping_add(1);
    k.wrapping_add(i & 1).wrapping_mul(half_row << 1)
}

#[inline]
const fn row_eff_len(i: usize) -> usize {
    if (i & 1) == 1 { i } else { i.wrapping_add(2) }
}

#[inline]
const fn canon(r: usize, c: usize) -> (usize, usize) {
    if (r >> 1) < (c >> 1) || (r == c && (r & 1) == 1) {
        (c ^ 1, r ^ 1)
    } else {
        (r, c)
    }
}

#[inline]
const fn half_idx(r: usize, c: usize) -> usize {
    let (i, j) = canon(r, c);
    row_offset(i).wrapping_add(j)
}

#[inline]
fn half_get(grid: &[i128], r: usize, c: usize) -> i128 {
    grid.get(half_idx(r, c)).copied().unwrap_or(INF)
}

#[inline]
fn half_get_diag(grid: &[i128], i: usize) -> i128 {
    grid.get(row_offset(i).wrapping_add(i ^ 1))
        .copied()
        .unwrap_or(INF)
}

#[inline]
fn edge_entails(grid: &[i128], r: usize, c: usize, lim: i128) -> bool {
    let v = half_get(grid, r, c);
    v < INF && v <= lim
}

#[inline]
fn edge_entails_canon(grid: &[i128], r: usize, c: usize, lim: i128) -> bool {
    let v = grid
        .get(row_offset(r).wrapping_add(c))
        .copied()
        .unwrap_or(INF);
    v < INF && v <= lim
}

#[inline]
fn half_set(grid: &mut [i128], r: usize, c: usize, val: i128) {
    if let Some(slot) = grid.get_mut(half_idx(r, c)) {
        *slot = val;
    }
}

#[inline]
fn half_min_set(grid: &mut [i128], r: usize, c: usize, val: i128) {
    if let Some(slot) = grid.get_mut(half_idx(r, c))
        && val < *slot
    {
        *slot = val;
    }
}

#[inline]
fn init_var_diagonals(grid: &mut [i128], var: usize) {
    let p = var.wrapping_mul(2);
    let ng = p.wrapping_add(1);
    half_set(grid, p, p, 0);
    if let Some(slot) = grid.get_mut(row_offset(ng).wrapping_add(ng)) {
        *slot = 0;
    }
}
