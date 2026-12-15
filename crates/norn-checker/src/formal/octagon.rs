//! Exact integer Octagon Abstract Domain (`±x ± y ≤ c`) with `0/1` Farkas
//! certificate emission on negative DBM cycles.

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

/// Hard upper bound on distinct octagon variables per domain.
pub const MAX_OCTAGON_VARS: usize = 128;

/// Zero-based variable identifier inside an [`OctagonDomain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VarId(pub usize);

/// An extended integer upper bound in `Z ∪ {+∞}`.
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

/// An octagonal integer linear constraint (`±x ± y ≤ c` or `x == y + c`).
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

/// Error returned when an octagon operation exceeds its budget or receives an unknown variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OctagonError {
    VariableBudgetExceeded { limit: usize },
    UnknownVariable(VarId),
    IncompatibleDimensions { lhs: usize, rhs: usize },
}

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

/// Canonical flat `2n × 2n` Difference-Bound Matrix octagon over integer variables.
#[derive(Debug, Clone)]
pub struct OctagonDomain {
    var_names: Vec<String>,
    name_to_id: BTreeMap<String, VarId>,
    matrix: Vec<Option<i128>>,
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

    /// Creates an empty (bottom) octagon with named variables.
    ///
    /// # Errors
    /// Returns [`OctagonError::VariableBudgetExceeded`] if `names` exceeds [`MAX_OCTAGON_VARS`].
    pub fn bottom_with_vars(names: &[&str]) -> Result<Self, OctagonError> {
        let mut d = Self::with_vars(names)?;
        d.mark_bottom();
        Ok(d)
    }

    /// Creates a top octagon pre-populated with named variables.
    ///
    /// # Errors
    /// Returns [`OctagonError::VariableBudgetExceeded`] if `names` exceeds [`MAX_OCTAGON_VARS`].
    pub fn with_vars(names: &[&str]) -> Result<Self, OctagonError> {
        let mut d = Self::new();
        for name in names {
            let _ = d.intern_var(name)?;
        }
        Ok(d)
    }

    #[must_use]
    pub fn var_count(&self) -> usize {
        self.var_names.len()
    }

    #[must_use]
    pub fn lookup_var(&self, name: &str) -> Option<VarId> {
        self.name_to_id.get(name).copied()
    }

    /// Returns an existing variable's [`VarId`], or allocates a new one.
    ///
    /// # Errors
    /// Returns [`OctagonError::VariableBudgetExceeded`] at [`MAX_OCTAGON_VARS`].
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
        let (od, nd) = (n.saturating_mul(2), n.saturating_add(1).saturating_mul(2));
        let mut next = vec![None; nd.saturating_mul(nd)];
        for r in 0..od {
            let (so, doff) = (r.saturating_mul(od), r.saturating_mul(nd));
            if let (Some(src), Some(dst)) = (
                self.matrix.get(so..so.saturating_add(od)),
                next.get_mut(doff..doff.saturating_add(od)),
            ) {
                dst.copy_from_slice(src);
            }
        }
        for i in od..nd {
            cell_set(&mut next, nd, i, i, Some(0));
        }
        self.matrix = next;
        let id = VarId(n);
        self.var_names.push(name.to_owned());
        self.name_to_id.insert(name.to_owned(), id);
        Ok(id)
    }

    /// Adds a single octagonal constraint and restores integer tight closure.
    ///
    /// # Errors
    /// Returns [`OctagonError::UnknownVariable`] if a variable is out of range.
    pub fn add_constraint(&mut self, constraint: OctagonConstraint) -> Result<(), OctagonError> {
        self.validate(constraint)?;
        if self.state == ClosureState::Bottom {
            return Ok(());
        }
        let d = self.dim();
        for_each_edge(constraint, |r, c, bound| {
            if let Some(v) = bound {
                if let Some(slot) = cell_idx(d, r, c).and_then(|i| self.matrix.get_mut(i))
                    && slot.is_none_or(|cur| v < cur)
                {
                    *slot = Some(v);
                }
                if let (Ok(ru), Ok(cu)) = (u8::try_from(r), u8::try_from(c)) {
                    self.raw
                        .entry((ru, cu))
                        .and_modify(|e| *e = (*e).min(v))
                        .or_insert(v);
                }
            }
        });
        self.state = ClosureState::Open;
        self.close();
        Ok(())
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

    /// Sound and complete integer entailment check.
    #[must_use]
    pub fn entails(&self, constraint: OctagonConstraint) -> bool {
        if self.validate(constraint).is_err() {
            return false;
        }
        let closed = self.closed();
        if closed.state == ClosureState::Bottom {
            return true;
        }
        let d = closed.dim();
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
            ok &= bound
                .is_some_and(|lim| cell_get(&closed.matrix, d, r, c).is_some_and(|v| v <= lim));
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

    fn pair_bound(&self, l: VarId, r: VarId, row: usize, col: usize) -> Option<i128> {
        let n = self.var_names.len();
        if l.0 >= n || r.0 >= n {
            return None;
        }
        let c = self.closed();
        (c.state != ClosureState::Bottom)
            .then(|| cell_get(&c.matrix, c.dim(), row, col))
            .flatten()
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
                let (l, r) = (self.closed(), other.closed());
                let m: Vec<_> = l
                    .matrix
                    .iter()
                    .zip(&r.matrix)
                    .map(|(&a, &b)| a.zip(b).map(|(x, y)| x.max(y)))
                    .collect();
                let raw = raw_from_grid(&m, d);
                (m, raw, true)
            }
            LatticeOp::Meet => {
                let m = self
                    .matrix
                    .iter()
                    .zip(&other.matrix)
                    .map(|(&a, &b)| opt_min(a, b))
                    .collect();
                let mut raw = self.raw.clone();
                for (&k, &v) in &other.raw {
                    raw.entry(k).and_modify(|e| *e = (*e).min(v)).or_insert(v);
                }
                (m, raw, true)
            }
            LatticeOp::Widen => {
                let nc = other.closed();
                let m: Vec<_> = self
                    .matrix
                    .iter()
                    .zip(&nc.matrix)
                    .map(|(&o, &n)| o.filter(|&ov| n.is_some_and(|nv| nv <= ov)))
                    .collect();
                let raw = raw_from_grid(&m, d);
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

    /// Convex-hull join (`self ⊔ other`).
    ///
    /// # Errors
    /// Returns [`OctagonError::IncompatibleDimensions`] if variable layouts differ.
    pub fn join(&self, other: &Self) -> Result<Self, OctagonError> {
        self.combine(other, LatticeOp::Join)
    }

    /// Intersection meet (`self ⊓ other`).
    ///
    /// # Errors
    /// Returns [`OctagonError::IncompatibleDimensions`] if variable layouts differ.
    pub fn meet(&self, other: &Self) -> Result<Self, OctagonError> {
        self.combine(other, LatticeOp::Meet)
    }

    /// Standard octagon widening (`self ∇ next`), intentionally left unclosed.
    ///
    /// # Errors
    /// Returns [`OctagonError::IncompatibleDimensions`] if variable layouts differ.
    pub fn widen(&self, next: &Self) -> Result<Self, OctagonError> {
        self.combine(next, LatticeOp::Widen)
    }

    /// Compute an inductive overapproximation for repeatedly applied transitions.
    ///
    /// # Errors
    /// Propagates errors from `transfer` or incompatible variable layouts.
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
        let (l, r) = (self.closed(), other.closed());
        (l.state == ClosureState::Bottom && r.state == ClosureState::Bottom)
            || (l.state != ClosureState::Bottom
                && r.state != ClosureState::Bottom
                && l.matrix == r.matrix)
    }

    /// Extracts an exact `0/1` [`Certificate::FarkasLra`] witness from a rational negative cycle.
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

    /// Emits and checks a negative-cycle Farkas certificate through [`norn_cert::verify`].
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

    /// Runs `O(n^3)` Floyd-Warshall shortest paths + integer tight closure.
    pub fn close(&mut self) {
        if self.state != ClosureState::Open {
            return;
        }
        let d = self.dim();
        if d == 0 {
            self.state = ClosureState::Closed;
            return;
        }
        if !fw_close(&mut self.matrix, d) {
            self.negative_cycle = extract_negative_cycle(&self.raw, d);
            self.state = ClosureState::Bottom;
            self.matrix.fill(None);
            return;
        }
        for i in 0..d {
            cell_set(&mut self.matrix, d, i, i, Some(0));
            if let Some(v) = cell_get(&self.matrix, d, i, i ^ 1) {
                cell_set(
                    &mut self.matrix,
                    d,
                    i,
                    i ^ 1,
                    Some(half_floor(v).saturating_mul(2)),
                );
            }
        }
        for i in 0..self.var_names.len() {
            let (p, n) = (pos(VarId(i)), neg(VarId(i)));
            if let (Some(lo), Some(hi)) = (
                cell_get(&self.matrix, d, p, n).map(half_floor),
                cell_get(&self.matrix, d, n, p).map(half_floor),
            ) && sat_add(lo, hi).is_some_and(|s| s < 0)
            {
                self.mark_bottom();
                return;
            }
        }
        let hf: Vec<_> = (0..d)
            .map(|a| cell_get(&self.matrix, d, a, a ^ 1).map(half_floor))
            .collect();
        let ht: Vec<_> = (0..d)
            .map(|b| cell_get(&self.matrix, d, b ^ 1, b).map(half_floor))
            .collect();
        for (a, &ha) in hf.iter().enumerate() {
            let Some(ha) = ha else { continue };
            let off = a.saturating_mul(d);
            if let Some(row) = self.matrix.get_mut(off..off.saturating_add(d)) {
                for (dst, &hb) in row.iter_mut().zip(&ht) {
                    if let Some(cand) = hb.and_then(|v| sat_add(ha, v))
                        && dst.is_none_or(|c| cand < c)
                    {
                        *dst = Some(cand);
                    }
                }
            }
        }
        for a in 0..d {
            for b in 0..d {
                let best = opt_min(
                    cell_get(&self.matrix, d, a, b),
                    cell_get(&self.matrix, d, b ^ 1, a ^ 1),
                );
                cell_set(&mut self.matrix, d, a, b, best);
                cell_set(&mut self.matrix, d, b ^ 1, a ^ 1, best);
            }
        }
        self.state = ClosureState::Closed;
    }

    fn dim(&self) -> usize {
        self.var_names.len().saturating_mul(2)
    }

    pub(super) fn mark_bottom(&mut self) {
        self.state = ClosureState::Bottom;
        self.negative_cycle = None;
        self.matrix.fill(None);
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

fn fw_close(dist: &mut [Option<i128>], d: usize) -> bool {
    for i in 0..d {
        if cell_get(dist, d, i, i).is_some_and(|w| w < 0) {
            return false;
        }
    }
    for k in 0..d {
        let ko = k.saturating_mul(d);
        for i in 0..d {
            let Some(mik) = (i != k).then(|| cell_get(dist, d, i, k)).flatten() else {
                continue;
            };
            if cell_get(dist, d, k, i)
                .and_then(|dki| sat_add(mik, dki))
                .is_some_and(|s| s < 0)
            {
                return false;
            }
            let io = i.saturating_mul(d);
            let (di, dk) = if i < k {
                dist.split_at_mut_checked(ko)
                    .map_or((&mut [][..], &[][..]), |(h, t)| {
                        (
                            h.get_mut(io..io.saturating_add(d)).unwrap_or(&mut []),
                            t.get(..d).unwrap_or(&[]),
                        )
                    })
            } else {
                dist.split_at_mut_checked(io)
                    .map_or((&mut [][..], &[][..]), |(h, t)| {
                        (
                            t.get_mut(..d).unwrap_or(&mut []),
                            h.get(ko..ko.saturating_add(d)).unwrap_or(&[]),
                        )
                    })
            };
            for (dst, &mkj) in di.iter_mut().zip(dk) {
                if let Some(cand) = mkj.and_then(|v| sat_add(mik, v))
                    && dst.is_none_or(|c| cand < c)
                {
                    *dst = Some(cand);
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

fn raw_from_grid(m: &[Option<i128>], d: usize) -> BTreeMap<(u8, u8), i128> {
    let mut raw = BTreeMap::new();
    for r in 0..d {
        for c in 0..d {
            if r != c
                && let Some(v) = cell_get(m, d, r, c)
                && let (Ok(ru), Ok(cu)) = (u8::try_from(r), u8::try_from(c))
            {
                raw.insert((ru, cu), v);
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

const fn half_floor(v: i128) -> i128 {
    match v.checked_div_euclid(2) {
        Some(x) => x,
        None => 0,
    }
}

fn opt_min(a: Option<i128>, b: Option<i128>) -> Option<i128> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

const fn pos(v: VarId) -> usize {
    v.0.saturating_mul(2)
}
const fn neg(v: VarId) -> usize {
    v.0.saturating_mul(2).saturating_add(1)
}
fn cell_idx(d: usize, r: usize, c: usize) -> Option<usize> {
    r.checked_mul(d)?.checked_add(c)
}
fn cell_get<T: Copy>(grid: &[Option<T>], d: usize, r: usize, c: usize) -> Option<T> {
    grid.get(cell_idx(d, r, c)?).copied().flatten()
}
fn cell_set<T>(grid: &mut [Option<T>], d: usize, r: usize, c: usize, val: Option<T>) {
    if let Some(slot) = cell_idx(d, r, c).and_then(|i| grid.get_mut(i)) {
        *slot = val;
    }
}
