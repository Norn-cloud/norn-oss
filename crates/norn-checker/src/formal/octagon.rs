#![doc = " Exact integer Octagon Abstract Domain (`±x ± y ≤ c`) with `0/1` Farkas"]
#![doc = " certificate emission on negative DBM cycles."]

use std::collections::{BTreeMap, BTreeSet};

use norn_cert::{
    BoundCertificate, CertBudget, CertGoal, Certificate, LinearInequality, Obligation,
    VerifiedCertificate,
};

mod guard_lowering;
pub mod scaled;

pub use guard_lowering::{
    AllenRelation, GuardEntailment, GuardLoweringResult, GuardSatResult, add_allen_relation,
    check_guard_entailment, check_guard_satisfiable, check_guards_overlap, lower_guard_conjunction,
};

#[doc = " Hard upper bound on distinct octagon variables per domain."]
pub const MAX_OCTAGON_VARS: usize = 128;

#[doc = " Zero-based variable identifier inside an [`OctagonDomain`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VarId(pub usize);

#[doc = " An extended integer upper bound in `Z ∪ {+∞}`."]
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
        self.as_finite().map_or(Self::PosInf, |v| {
            Self::Finite(half_floor(v).saturating_mul(2))
        })
    }

    #[must_use]
    pub const fn as_finite(self) -> Option<i128> {
        match self {
            Self::Finite(v) => Some(v),
            Self::PosInf => None,
        }
    }
}

#[doc = " An octagonal integer linear constraint (`±x ± y ≤ c` or `x == y + c`)."]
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

#[doc = " Error returned when an octagon operation exceeds its budget or receives an unknown variable."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OctagonError {
    VariableBudgetExceeded { limit: usize },
    UnknownVariable(VarId),
    IncompatibleDimensions { lhs: usize, rhs: usize },
}

#[doc = " Sentinel value representing `+∞` in the coherent half-matrix DBM."]
const INF: i128 = i128::MAX;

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
    Owned(OctagonDomain),
}

impl ClosedRef<'_> {
    const fn get(&self) -> &OctagonDomain {
        match self {
            Self::Borrowed(d) => d,
            Self::Owned(d) => d,
        }
    }
}

#[doc = " Canonical coherent lower-triangular half-matrix Difference-Bound Matrix octagon"]
#[doc = " over integer variables (`2n(n+1)` `i128` cells with `i128::MAX` as `+∞`)."]
#[derive(Debug, Clone)]
pub struct OctagonDomain {
    var_names: Vec<String>,
    name_to_id: BTreeMap<String, VarId>,
    matrix: Vec<i128>,
    raw: BTreeMap<(u8, u8), i128>,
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
            var_names: Vec::new(),
            name_to_id: BTreeMap::new(),
            matrix: Vec::new(),
            raw: BTreeMap::new(),
            negative_cycle: None,
            state: ClosureState::Closed,
        }
    }

    #[doc = " Creates an empty (bottom) octagon with named variables."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`OctagonError::VariableBudgetExceeded`] if `names` exceeds [`MAX_OCTAGON_VARS`]."]
    pub fn bottom_with_vars(names: &[&str]) -> Result<Self, OctagonError> {
        let mut d = Self::with_vars(names)?;
        d.mark_bottom();
        Ok(d)
    }

    #[doc = " Creates a top octagon pre-populated with named variables in a single allocation."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`OctagonError::VariableBudgetExceeded`] if `names` exceeds [`MAX_OCTAGON_VARS`]."]
    pub fn with_vars(names: &[&str]) -> Result<Self, OctagonError> {
        let mut var_names = Vec::with_capacity(names.len().min(MAX_OCTAGON_VARS));
        let mut name_to_id = BTreeMap::new();
        for &name in names {
            if name_to_id.contains_key(name) {
                continue;
            }
            let n = var_names.len();
            if n >= MAX_OCTAGON_VARS {
                return Err(OctagonError::VariableBudgetExceeded {
                    limit: MAX_OCTAGON_VARS,
                });
            }
            let owned = name.to_owned();
            name_to_id.insert(owned.clone(), VarId(n));
            var_names.push(owned);
        }
        let n = var_names.len();
        let mut matrix = vec![INF; half_size(n)];
        for v in 0..n {
            init_var_diagonals(&mut matrix, v);
        }
        Ok(Self {
            var_names,
            name_to_id,
            matrix,
            raw: BTreeMap::new(),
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
        self.name_to_id.get(name).copied()
    }

    #[doc = " Returns an existing variable's [`VarId`], or allocates a new one in amortized `O(n)`"]
    #[doc = " by appending the new variable's lower-triangular rows without copying prior rows."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`OctagonError::VariableBudgetExceeded`] at [`MAX_OCTAGON_VARS`]."]
    pub fn intern_var(&mut self, name: &str) -> Result<VarId, OctagonError> {
        if let Some(id) = self.name_to_id.get(name).copied() {
            return Ok(id);
        }
        let n = self.var_names.len();
        if n >= MAX_OCTAGON_VARS {
            return Err(OctagonError::VariableBudgetExceeded {
                limit: MAX_OCTAGON_VARS,
            });
        }
        let new_n = n.saturating_add(1);
        self.matrix.resize(half_size(new_n), INF);
        if self.state != ClosureState::Bottom {
            init_var_diagonals(&mut self.matrix, n);
        }
        let id = VarId(n);
        self.var_names.push(name.to_owned());
        self.name_to_id.insert(name.to_owned(), id);
        Ok(id)
    }

    #[doc = " Adds a single octagonal constraint and restores integer tight closure."]
    #[doc = " Uses Mine's `O(n^2)` incremental tight closure when the domain is already closed."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`OctagonError::UnknownVariable`] if a variable is out of range."]
    pub fn add_constraint(&mut self, constraint: OctagonConstraint) -> Result<(), OctagonError> {
        self.validate(constraint)?;
        if self.state == ClosureState::Bottom {
            return Ok(());
        }
        let mut atomic_edges: [(usize, usize, i128); 2] = [(0, 0, INF); 2];
        let mut atomic_len = 0usize;
        for_each_edge(constraint, |r, c, bound| {
            if let Some(v) = bound
                && v < INF
            {
                if let (Ok(ru), Ok(cu)) = (u8::try_from(r), u8::try_from(c)) {
                    self.raw
                        .entry((ru, cu))
                        .and_modify(|e| *e = (*e).min(v))
                        .or_insert(v);
                }
                let (cr, cc) = canon(r, c);
                if let Some(existing) = atomic_edges
                    .get_mut(..atomic_len)
                    .and_then(|slice| slice.iter_mut().find(|(er, ec, _)| *er == cr && *ec == cc))
                {
                    existing.2 = existing.2.min(v);
                } else if let Some(slot) = atomic_edges.get_mut(atomic_len) {
                    *slot = (cr, cc, v);
                    atomic_len = atomic_len.saturating_add(1);
                }
            }
        });
        if atomic_len == 0 {
            return Ok(());
        }
        if self.state == ClosureState::Closed {
            let d = self.dim();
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

    #[doc = " `O(n^2)` incremental tight closure for adding one coherent edge pair `(a, b, w)` and"]
    #[doc = " `(b^1, a^1, w)` to an already tightly-closed domain. Returns `false` if Bottom was reached."]
    fn incremental_add_edge(&mut self, a: usize, b: usize, w: i128, d: usize) -> bool {
        if w >= half_get(&self.matrix, a, b) {
            return true;
        }
        let back_edge = half_get(&self.matrix, b, a);
        if sat_add_inf(w, back_edge) < 0 {
            self.negative_cycle = extract_negative_cycle(&self.raw, d);
            self.state = ClosureState::Bottom;
            self.matrix.fill(INF);
            return false;
        }
        let na = a ^ 1;
        let nb = b ^ 1;
        let self_dual = b == na;
        let b_flip = half_get(&self.matrix, b, nb);
        let a_flip = half_get(&self.matrix, na, a);
        if !self_dual && sat_add_inf(sat_add_inf(w, b_flip), sat_add_inf(w, a_flip)) < 0 {
            self.negative_cycle = extract_negative_cycle(&self.raw, d);
            self.state = ClosureState::Bottom;
            self.matrix.fill(INF);
            return false;
        }

        let mut col_a = Vec::with_capacity(d);
        let mut col_nb = Vec::with_capacity(d);
        let mut row_b = Vec::with_capacity(d);
        let mut row_na = Vec::with_capacity(d);
        for i in 0..d {
            col_a.push(half_get(&self.matrix, i, a));
            col_nb.push(half_get(&self.matrix, i, nb));
            row_b.push(half_get(&self.matrix, b, i));
            row_na.push(half_get(&self.matrix, na, i));
        }

        let w_bb_w = if self_dual {
            INF
        } else {
            sat_add_inf(sat_add_inf(w, b_flip), w)
        };
        let w_aa_w = if self_dual {
            INF
        } else {
            sat_add_inf(sat_add_inf(w, a_flip), w)
        };

        for i in 0..d {
            let ca = col_a.get(i).copied().unwrap_or(INF);
            let cnb = col_nb.get(i).copied().unwrap_or(INF);
            let ca_w = sat_add_inf(ca, w);
            let cnb_w = sat_add_inf(cnb, w);
            let ca_bb = sat_add_inf(ca, w_bb_w);
            let cnb_aa = sat_add_inf(cnb, w_aa_w);
            let row_len = (i >> 1).saturating_add(1).saturating_mul(2);
            let row_off = row_offset(i);
            let skip_odd_diag = (i & 1) == 1;
            if let Some(row_slice) = self
                .matrix
                .get_mut(row_off..row_off.saturating_add(row_len))
            {
                for (j, slot) in row_slice.iter_mut().enumerate() {
                    if skip_odd_diag && j == i {
                        continue;
                    }
                    let rb = row_b.get(j).copied().unwrap_or(INF);
                    let rna = row_na.get(j).copied().unwrap_or(INF);
                    let c1 = sat_add_inf(ca_w, rb);
                    let c2 = sat_add_inf(cnb_w, rna);
                    let c3 = sat_add_inf(ca_bb, rna);
                    let c4 = sat_add_inf(cnb_aa, rb);
                    let best = c1.min(c2).min(c3).min(c4);
                    if best < *slot {
                        *slot = best;
                    }
                }
            }
        }

        self.tighten_and_strong_close(d)
    }

    fn as_closed(&self) -> ClosedRef<'_> {
        if self.state == ClosureState::Open {
            ClosedRef::Owned(self.closed())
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

    #[doc = " Sound and complete integer entailment check (zero-clone when already closed)."]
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
        if let OctagonConstraint::UpperBound { bound, .. } = constraint
            && bound.checked_mul(2).is_none()
        {
            return bound > 0;
        }
        if let OctagonConstraint::LowerBound { bound, .. } = constraint
            && bound.checked_neg().and_then(|v| v.checked_mul(2)).is_none()
        {
            return bound < 0;
        }
        if let OctagonConstraint::EqualOffset { offset, .. } = constraint
            && offset.checked_neg().is_none()
        {
            return false;
        }
        let mut ok = true;
        for_each_edge(constraint, |r, c, bound| {
            ok &= bound.is_some_and(|lim| {
                let v = half_get(&closed.matrix, r, c);
                v < INF && v <= lim
            });
        });
        ok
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
        let (matrix, raw, close) = match op {
            LatticeOp::Join => {
                let (l_ref, r_ref) = (self.as_closed(), other.as_closed());
                let (l, r) = (l_ref.get(), r_ref.get());
                let m: Vec<i128> = l
                    .matrix
                    .iter()
                    .zip(&r.matrix)
                    .map(|(&a, &b)| if a == INF || b == INF { INF } else { a.max(b) })
                    .collect();
                let raw = raw_from_half(&m, d);
                (m, raw, true)
            }
            LatticeOp::Meet => {
                let m: Vec<i128> = self
                    .matrix
                    .iter()
                    .zip(&other.matrix)
                    .map(|(&a, &b)| a.min(b))
                    .collect();
                let mut raw = self.raw.clone();
                for (&k, &v) in &other.raw {
                    raw.entry(k).and_modify(|e| *e = (*e).min(v)).or_insert(v);
                }
                (m, raw, true)
            }
            LatticeOp::Widen => {
                let nc_ref = other.as_closed();
                let nc = nc_ref.get();
                let m: Vec<i128> = self
                    .matrix
                    .iter()
                    .zip(&nc.matrix)
                    .map(|(&o, &n)| if o < INF && n <= o { o } else { INF })
                    .collect();
                let raw = raw_from_half(&m, d);
                (m, raw, false)
            }
        };
        let mut out = Self {
            var_names: self.var_names.clone(),
            name_to_id: self.name_to_id.clone(),
            matrix,
            raw,
            negative_cycle: None,
            state: ClosureState::Open,
        };
        if close {
            out.close();
        }
        Ok(out)
    }

    #[doc = " Convex-hull join (`self ⊔ other`)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`OctagonError::IncompatibleDimensions`] if variable layouts differ."]
    pub fn join(&self, other: &Self) -> Result<Self, OctagonError> {
        self.combine(other, LatticeOp::Join)
    }

    #[doc = " Intersection meet (`self ⊓ other`)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`OctagonError::IncompatibleDimensions`] if variable layouts differ."]
    pub fn meet(&self, other: &Self) -> Result<Self, OctagonError> {
        self.combine(other, LatticeOp::Meet)
    }

    #[doc = " Standard octagon widening (`self ∇ next`), intentionally left unclosed."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`OctagonError::IncompatibleDimensions`] if variable layouts differ."]
    pub fn widen(&self, next: &Self) -> Result<Self, OctagonError> {
        self.combine(next, LatticeOp::Widen)
    }

    #[doc = " Compute an inductive overapproximation for repeatedly applied transitions."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Propagates errors from `transfer` or incompatible variable layouts."]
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

    #[doc = " Extracts an exact `0/1` [`Certificate::FarkasLra`] witness from a rational negative cycle."]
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
        let (mut rows, mut mults, mut hits) = (Vec::new(), Vec::new(), 0_usize);
        for (&(r, c), &val) in &self.raw {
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

    #[doc = " Emits and checks a negative-cycle Farkas certificate through [`norn_cert::verify`]."]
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

    #[doc = " Runs half-matrix Floyd-Warshall shortest paths + integer tight closure."]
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
        if !fw_close_half(&mut self.matrix, n) {
            self.negative_cycle = extract_negative_cycle(&self.raw, d);
            self.state = ClosureState::Bottom;
            self.matrix.fill(INF);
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
            let v = half_get(&self.matrix, i, i ^ 1);
            if v < INF {
                half_set(&mut self.matrix, i, i ^ 1, half_floor(v).saturating_mul(2));
            }
        }
        for i in 0..n {
            let (p, ng) = (pos(VarId(i)), neg(VarId(i)));
            let lo = half_get(&self.matrix, p, ng);
            let hi = half_get(&self.matrix, ng, p);
            if lo < INF && hi < INF && sat_add_inf(half_floor(lo), half_floor(hi)) < 0 {
                self.mark_bottom();
                return false;
            }
        }
        let hf: Vec<i128> = (0..d)
            .map(|a| {
                let v = half_get(&self.matrix, a, a ^ 1);
                if v < INF { half_floor(v) } else { INF }
            })
            .collect();
        let ht: Vec<i128> = (0..d)
            .map(|b| {
                let v = half_get(&self.matrix, b ^ 1, b);
                if v < INF { half_floor(v) } else { INF }
            })
            .collect();
        for (a, &ha) in hf.iter().enumerate() {
            if ha == INF {
                continue;
            }
            let row_len = (a >> 1).saturating_add(1).saturating_mul(2);
            let off = row_offset(a);
            let skip_odd_diag = (a & 1) == 1;
            if let Some(row) = self.matrix.get_mut(off..off.saturating_add(row_len)) {
                for (b, (dst, &hb)) in row.iter_mut().zip(&ht).enumerate() {
                    if skip_odd_diag && b == a {
                        continue;
                    }
                    let cand = sat_add_inf(ha, hb);
                    if cand < *dst {
                        *dst = cand;
                    }
                }
            }
        }
        self.state = ClosureState::Closed;
        true
    }

    fn dim(&self) -> usize {
        self.var_names.len().saturating_mul(2)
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

fn for_each_edge(c: OctagonConstraint, mut f: impl FnMut(usize, usize, Option<i128>)) {
    match c {
        OctagonConstraint::UpperBound { var, bound } => f(neg(var), pos(var), bound.checked_mul(2)),
        OctagonConstraint::LowerBound { var, bound } => {
            f(
                pos(var),
                neg(var),
                bound.checked_neg().and_then(|v| v.checked_mul(2)),
            );
        }
        OctagonConstraint::DiffLe { lhs, rhs, bound } => {
            f(pos(rhs), pos(lhs), Some(bound));
            f(neg(lhs), neg(rhs), Some(bound));
        }
        OctagonConstraint::SumLe { lhs, rhs, bound } => {
            f(neg(lhs), pos(rhs), Some(bound));
            f(neg(rhs), pos(lhs), Some(bound));
        }
        OctagonConstraint::NegSumLe { lhs, rhs, bound } => {
            f(pos(lhs), neg(rhs), Some(bound));
            f(pos(rhs), neg(lhs), Some(bound));
        }
        OctagonConstraint::EqualOffset { lhs, rhs, offset } => {
            let rev = offset.checked_neg();
            f(pos(rhs), pos(lhs), Some(offset));
            f(neg(lhs), neg(rhs), Some(offset));
            f(pos(lhs), pos(rhs), rev);
            f(neg(rhs), neg(lhs), rev);
        }
    }
}

fn fw_close_half(dist: &mut [i128], n: usize) -> bool {
    let d = n.saturating_mul(2);
    for v in 0..n {
        if half_get(dist, v.saturating_mul(2), v.saturating_mul(2)) < 0 {
            return false;
        }
    }
    let mut col0 = vec![INF; d];
    let mut col1 = vec![INF; d];
    let mut row0 = vec![INF; d];
    let mut row1 = vec![INF; d];
    for v in 0..n {
        let k0 = v.saturating_mul(2);
        let k1 = k0.saturating_add(1);
        let d01 = half_get(dist, k0, k1);
        let d10 = half_get(dist, k1, k0);
        if sat_add_inf(d01, d10) < 0 {
            return false;
        }
        for i in 0..d {
            let c0 = half_get(dist, i, k0);
            let c1 = half_get(dist, i, k1);
            let r0 = half_get(dist, k0, i);
            let r1 = half_get(dist, k1, i);
            if sat_add_inf(c0, r0) < 0 || sat_add_inf(c1, r1) < 0 {
                return false;
            }
            if let Some(s) = col0.get_mut(i) {
                *s = c0;
            }
            if let Some(s) = col1.get_mut(i) {
                *s = c1;
            }
            if let Some(s) = row0.get_mut(i) {
                *s = r0;
            }
            if let Some(s) = row1.get_mut(i) {
                *s = r1;
            }
        }
        for i in 0..d {
            let c0 = col0.get(i).copied().unwrap_or(INF);
            let c1 = col1.get(i).copied().unwrap_or(INF);
            let c0_d01 = sat_add_inf(c0, d01);
            let c1_d10 = sat_add_inf(c1, d10);
            let row_len = (i >> 1).saturating_add(1).saturating_mul(2);
            let off = row_offset(i);
            let skip_odd_diag = (i & 1) == 1;
            if let Some(row_slice) = dist.get_mut(off..off.saturating_add(row_len)) {
                for (j, slot) in row_slice.iter_mut().enumerate() {
                    if skip_odd_diag && j == i {
                        continue;
                    }
                    let r0 = row0.get(j).copied().unwrap_or(INF);
                    let r1 = row1.get(j).copied().unwrap_or(INF);
                    let p0 = sat_add_inf(c0, r0);
                    let p1 = sat_add_inf(c1, r1);
                    let p01 = sat_add_inf(c0_d01, r1);
                    let p10 = sat_add_inf(c1_d10, r0);
                    let best = p0.min(p1).min(p01).min(p10);
                    if best < *slot {
                        *slot = best;
                    }
                }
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
    for r in 0..d {
        for c in 0..d {
            if r != c {
                let v = half_get(m, r, c);
                if v < INF
                    && let (Ok(ru), Ok(cu)) = (u8::try_from(r), u8::try_from(c))
                {
                    raw.insert((ru, cu), v);
                }
            }
        }
    }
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

const fn half_floor(v: i128) -> i128 {
    match v.checked_div_euclid(2) {
        Some(x) => x,
        None => 0,
    }
}

const fn pos(v: VarId) -> usize {
    v.0.saturating_mul(2)
}
const fn neg(v: VarId) -> usize {
    v.0.saturating_mul(2).saturating_add(1)
}
const fn half_size(n: usize) -> usize {
    n.saturating_mul(n.saturating_add(1)).saturating_mul(2)
}
const fn row_offset(i: usize) -> usize {
    let k = i >> 1;
    let row_len = k.saturating_add(1).saturating_mul(2);
    let base = k.saturating_mul(row_len);
    if i & 1 == 0 {
        base
    } else {
        base.saturating_add(row_len)
    }
}
const fn canon(r: usize, c: usize) -> (usize, usize) {
    if (r >> 1) < (c >> 1) || (r == c && (r & 1) == 1) {
        (c ^ 1, r ^ 1)
    } else {
        (r, c)
    }
}
const fn half_idx(r: usize, c: usize) -> usize {
    let (i, j) = canon(r, c);
    row_offset(i).saturating_add(j)
}
fn half_get(grid: &[i128], r: usize, c: usize) -> i128 {
    grid.get(half_idx(r, c)).copied().unwrap_or(INF)
}
fn half_set(grid: &mut [i128], r: usize, c: usize, val: i128) {
    if let Some(slot) = grid.get_mut(half_idx(r, c)) {
        *slot = val;
    }
}
fn half_min_set(grid: &mut [i128], r: usize, c: usize, val: i128) {
    if let Some(slot) = grid.get_mut(half_idx(r, c))
        && val < *slot
    {
        *slot = val;
    }
}
fn init_var_diagonals(grid: &mut [i128], var: usize) {
    let p = var.saturating_mul(2);
    let ng = p.saturating_add(1);
    half_set(grid, p, p, 0);
    if let Some(slot) = grid.get_mut(row_offset(ng).saturating_add(ng)) {
        *slot = 0;
    }
}
