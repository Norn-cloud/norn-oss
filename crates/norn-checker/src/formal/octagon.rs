//! Exact integer Octagon Abstract Domain (`±x ± y ≤ c`).
//!
//! Backed by a canonical `2n × 2n` Difference-Bound Matrix (DBM) over
//! [`Bound`] (`Finite(i128) | PosInf`) using checked/saturating `i128`
//! arithmetic so intermediate operations never overflow.
//!
//! Implements Floyd-Warshall shortest-path closure combined with exact integer
//! tightening (`m[a, b] = min(m[a, b], floor(m[a, bar(a)] / 2) + floor(m[bar(b), b] / 2))`),
//! yielding sound and complete satisfiability, entailment, convex-hull join,
//! intersection meet, and guaranteed-terminating widening in `O(n^3)` time
//! inside WASM with zero external solver dependencies.

use std::collections::BTreeMap;

mod guard_lowering;
pub mod scaled;

pub use guard_lowering::{
    AllenRelation, GuardEntailment, GuardLoweringResult, GuardSatResult, add_allen_relation,
    check_guard_entailment, check_guard_satisfiable, check_guards_overlap, lower_guard_conjunction,
};

/// Hard upper bound on distinct octagon variables per domain to keep `O(n^3)`
/// closure strictly bounded inside Ring-0 WASM admission.
pub const MAX_OCTAGON_VARS: usize = 128;

/// Zero-based variable identifier inside an [`OctagonDomain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VarId(pub usize);

/// An extended integer upper bound in `Z ∪ {+∞}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bound {
    /// A finite exact integer bound.
    Finite(i128),
    /// Positive infinity (`+∞`, unconstrained).
    PosInf,
}

impl Bound {
    /// Saturating extended-integer addition (`+∞ + anything = +∞`).
    #[must_use]
    pub fn saturating_add(self, other: Self) -> Self {
        match (self, other) {
            (Self::Finite(lhs), Self::Finite(rhs)) => match lhs.checked_add(rhs) {
                Some(sum) => Self::Finite(sum),
                None => {
                    if lhs > 0 {
                        Self::PosInf
                    } else {
                        Self::Finite(i128::MIN)
                    }
                }
            },
            (Self::PosInf, _) | (_, Self::PosInf) => Self::PosInf,
        }
    }

    /// Exact integer floor division by 2 (`floor(self / 2)`), preserving `+∞`.
    #[must_use]
    pub fn half_floor(self) -> Self {
        match self {
            Self::Finite(value) => Self::Finite(value.checked_div_euclid(2).unwrap_or(0)),
            Self::PosInf => Self::PosInf,
        }
    }

    /// Tightens an integer unary bound `2 * v <= d` to `2 * floor(d / 2)`.
    #[must_use]
    pub fn tighten_even(self) -> Self {
        match self {
            Self::Finite(value) => {
                let half = value.checked_div_euclid(2).unwrap_or(0);
                Self::Finite(half.saturating_mul(2))
            }
            Self::PosInf => Self::PosInf,
        }
    }

    /// Exact finite value, if bounded.
    #[must_use]
    pub const fn as_finite(self) -> Option<i128> {
        match self {
            Self::Finite(value) => Some(value),
            Self::PosInf => None,
        }
    }
}

/// An octagonal integer linear constraint (`±x ± y ≤ c` or `x == y + c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OctagonConstraint {
    /// `var <= bound`
    UpperBound {
        /// Constrained variable.
        var: VarId,
        /// Inclusive upper bound.
        bound: i128,
    },
    /// `var >= bound`
    LowerBound {
        /// Constrained variable.
        var: VarId,
        /// Inclusive lower bound.
        bound: i128,
    },
    /// `lhs - rhs <= bound`
    DiffLe {
        /// Positive variable.
        lhs: VarId,
        /// Subtracted variable.
        rhs: VarId,
        /// Inclusive upper bound on `lhs - rhs`.
        bound: i128,
    },
    /// `lhs + rhs <= bound`
    SumLe {
        /// First variable.
        lhs: VarId,
        /// Second variable.
        rhs: VarId,
        /// Inclusive upper bound on `lhs + rhs`.
        bound: i128,
    },
    /// `-lhs - rhs <= bound` (equivalently `lhs + rhs >= -bound`).
    NegSumLe {
        /// First variable.
        lhs: VarId,
        /// Second variable.
        rhs: VarId,
        /// Inclusive upper bound on `-lhs - rhs`.
        bound: i128,
    },
    /// `lhs == rhs + offset`
    EqualOffset {
        /// Left-hand variable.
        lhs: VarId,
        /// Right-hand variable.
        rhs: VarId,
        /// Exact integer offset.
        offset: i128,
    },
}

/// Error returned when an octagon operation exceeds its deterministic budget
/// or receives an out-of-range variable identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OctagonError {
    /// Adding another variable would exceed [`MAX_OCTAGON_VARS`].
    VariableBudgetExceeded {
        /// Maximum supported variable count.
        limit: usize,
    },
    /// Constraint references a [`VarId`] outside the domain.
    UnknownVariable(VarId),
    /// Domains passed to a binary lattice operation do not share the same
    /// variable layout.
    IncompatibleDimensions {
        /// Left domain variable count.
        lhs: usize,
        /// Right domain variable count.
        rhs: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClosureState {
    Bottom,
    Open,
    Closed,
}

/// Canonical `2n × 2n` Difference-Bound Matrix octagon over integer variables.
///
/// Row/column convention: entry `matrix[r * 2n + c] = d` encodes
/// `v'_c - v'_r <= d`, where `v'_{2i} = +x_i` and `v'_{2i+1} = -x_i`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OctagonDomain {
    var_names: Vec<String>,
    name_to_id: BTreeMap<String, VarId>,
    /// Flat row-major `2n × 2n` matrix of upper bounds.
    matrix: Vec<Bound>,
    state: ClosureState,
}

impl Default for OctagonDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl OctagonDomain {
    /// Creates an unconstrained (top) octagon with zero variables.
    #[must_use]
    pub fn new() -> Self {
        Self {
            var_names: Vec::new(),
            name_to_id: BTreeMap::new(),
            matrix: Vec::new(),
            state: ClosureState::Closed,
        }
    }

    /// Creates an empty (bottom / unsatisfiable) octagon with `n` unnamed
    /// variables (capped at [`MAX_OCTAGON_VARS`]).
    pub fn bottom_with_vars(names: &[&str]) -> Result<Self, OctagonError> {
        let mut domain = Self::with_vars(names)?;
        domain.mark_bottom();
        Ok(domain)
    }

    /// Creates a top octagon pre-populated with named variables.
    pub fn with_vars(names: &[&str]) -> Result<Self, OctagonError> {
        let mut domain = Self::new();
        for name in names {
            let _ = domain.intern_var(name)?;
        }
        Ok(domain)
    }

    /// Number of declared variables `n`.
    #[must_use]
    pub fn var_count(&self) -> usize {
        self.var_names.len()
    }

    /// Looks up a variable id by name.
    #[must_use]
    pub fn lookup_var(&self, name: &str) -> Option<VarId> {
        self.name_to_id.get(name).copied()
    }

    /// Returns an existing variable's [`VarId`], or allocates a new one while
    /// preserving all existing constraints.
    pub fn intern_var(&mut self, name: &str) -> Result<VarId, OctagonError> {
        if let Some(existing) = self.name_to_id.get(name).copied() {
            return Ok(existing);
        }
        let old_n = self.var_names.len();
        if old_n >= MAX_OCTAGON_VARS {
            return Err(OctagonError::VariableBudgetExceeded {
                limit: MAX_OCTAGON_VARS,
            });
        }
        let new_n = old_n.saturating_add(1);
        let old_dim = old_n.saturating_mul(2);
        let new_dim = new_n.saturating_mul(2);
        let new_len = new_dim.saturating_mul(new_dim);
        let mut expanded = vec![Bound::PosInf; new_len];
        for r in 0..old_dim {
            for c in 0..old_dim {
                if let Some(val) = self.raw_get(old_dim, r, c) {
                    set_in(&mut expanded, new_dim, r, c, val);
                }
            }
        }
        for i in old_dim..new_dim {
            set_in(&mut expanded, new_dim, i, i, Bound::Finite(0));
        }
        let id = VarId(old_n);
        self.var_names.push(name.to_owned());
        self.name_to_id.insert(name.to_owned(), id);
        self.matrix = expanded;
        Ok(id)
    }

    /// Adds a single octagonal constraint and restores integer tight closure.
    pub fn add_constraint(&mut self, constraint: OctagonConstraint) -> Result<(), OctagonError> {
        self.validate_constraint(constraint)?;
        if self.state == ClosureState::Bottom {
            return Ok(());
        }
        match constraint {
            OctagonConstraint::UpperBound { var, bound } => {
                let doubled = bound.checked_mul(2).map_or(Bound::PosInf, Bound::Finite);
                self.tighten_cell(neg_idx(var), pos_idx(var), doubled);
            }
            OctagonConstraint::LowerBound { var, bound } => {
                let negated = bound
                    .checked_neg()
                    .and_then(|v| v.checked_mul(2))
                    .map_or(Bound::PosInf, Bound::Finite);
                self.tighten_cell(pos_idx(var), neg_idx(var), negated);
            }
            OctagonConstraint::DiffLe { lhs, rhs, bound } => {
                let b = Bound::Finite(bound);
                self.tighten_cell(pos_idx(rhs), pos_idx(lhs), b);
                self.tighten_cell(neg_idx(lhs), neg_idx(rhs), b);
            }
            OctagonConstraint::SumLe { lhs, rhs, bound } => {
                let b = Bound::Finite(bound);
                self.tighten_cell(neg_idx(lhs), pos_idx(rhs), b);
                self.tighten_cell(neg_idx(rhs), pos_idx(lhs), b);
            }
            OctagonConstraint::NegSumLe { lhs, rhs, bound } => {
                let b = Bound::Finite(bound);
                self.tighten_cell(pos_idx(lhs), neg_idx(rhs), b);
                self.tighten_cell(pos_idx(rhs), neg_idx(lhs), b);
            }
            OctagonConstraint::EqualOffset { lhs, rhs, offset } => {
                let fwd = Bound::Finite(offset);
                let rev = offset.checked_neg().map_or(Bound::PosInf, Bound::Finite);
                self.tighten_cell(pos_idx(rhs), pos_idx(lhs), fwd);
                self.tighten_cell(neg_idx(lhs), neg_idx(rhs), fwd);
                self.tighten_cell(pos_idx(lhs), pos_idx(rhs), rev);
                self.tighten_cell(neg_idx(rhs), neg_idx(lhs), rev);
            }
        }
        self.state = ClosureState::Open;
        self.close();
        Ok(())
    }

    /// Returns whether the octagon has at least one integer solution.
    #[must_use]
    pub fn is_satisfiable(&self) -> bool {
        match self.state {
            ClosureState::Bottom => false,
            ClosureState::Closed => true,
            ClosureState::Open => {
                let mut copy = self.clone();
                copy.close();
                copy.state != ClosureState::Bottom
            }
        }
    }

    /// Returns a tightly closed copy of this domain.
    #[must_use]
    pub fn closed(&self) -> Self {
        if self.state != ClosureState::Open {
            return self.clone();
        }
        let mut copy = self.clone();
        copy.close();
        copy
    }

    /// Sound and complete integer entailment check: does every integer point
    /// satisfying `self` also satisfy `constraint`?
    #[must_use]
    pub fn entails(&self, constraint: OctagonConstraint) -> bool {
        if self.validate_constraint(constraint).is_err() {
            return false;
        }
        let closed = self.closed();
        if closed.state == ClosureState::Bottom {
            return true;
        }
        let dim = closed.dim();
        match constraint {
            OctagonConstraint::UpperBound { var, bound } => {
                let Some(doubled) = bound.checked_mul(2) else {
                    return bound > 0;
                };
                closed
                    .raw_get(dim, neg_idx(var), pos_idx(var))
                    .is_some_and(|cell| cell <= Bound::Finite(doubled))
            }
            OctagonConstraint::LowerBound { var, bound } => {
                let Some(neg_doubled) = bound.checked_neg().and_then(|v| v.checked_mul(2)) else {
                    return bound < 0;
                };
                closed
                    .raw_get(dim, pos_idx(var), neg_idx(var))
                    .is_some_and(|cell| cell <= Bound::Finite(neg_doubled))
            }
            OctagonConstraint::DiffLe { lhs, rhs, bound } => closed
                .raw_get(dim, pos_idx(rhs), pos_idx(lhs))
                .is_some_and(|cell| cell <= Bound::Finite(bound)),
            OctagonConstraint::SumLe { lhs, rhs, bound } => closed
                .raw_get(dim, neg_idx(lhs), pos_idx(rhs))
                .is_some_and(|cell| cell <= Bound::Finite(bound)),
            OctagonConstraint::NegSumLe { lhs, rhs, bound } => closed
                .raw_get(dim, pos_idx(lhs), neg_idx(rhs))
                .is_some_and(|cell| cell <= Bound::Finite(bound)),
            OctagonConstraint::EqualOffset { lhs, rhs, offset } => {
                let Some(neg_offset) = offset.checked_neg() else {
                    return false;
                };
                closed.entails(OctagonConstraint::DiffLe {
                    lhs,
                    rhs,
                    bound: offset,
                }) && closed.entails(OctagonConstraint::DiffLe {
                    lhs: rhs,
                    rhs: lhs,
                    bound: neg_offset,
                })
            }
        }
    }

    /// Exact inclusive lower bound on `var`, if finite.
    #[must_use]
    pub fn lower_bound(&self, var: VarId) -> Option<i128> {
        if var.0 >= self.var_names.len() {
            return None;
        }
        let closed = self.closed();
        if closed.state == ClosureState::Bottom {
            return None;
        }
        let cell = closed.raw_get(closed.dim(), pos_idx(var), neg_idx(var))?;
        cell.half_floor().as_finite().and_then(i128::checked_neg)
    }

    /// Exact inclusive upper bound on `var`, if finite.
    #[must_use]
    pub fn upper_bound(&self, var: VarId) -> Option<i128> {
        if var.0 >= self.var_names.len() {
            return None;
        }
        let closed = self.closed();
        if closed.state == ClosureState::Bottom {
            return None;
        }
        let cell = closed.raw_get(closed.dim(), neg_idx(var), pos_idx(var))?;
        cell.half_floor().as_finite()
    }

    /// Exact inclusive upper bound on `lhs - rhs`, if finite.
    #[must_use]
    pub fn difference_upper_bound(&self, lhs: VarId, rhs: VarId) -> Option<i128> {
        self.pair_bound((lhs, rhs), pos_idx(rhs), pos_idx(lhs))
    }

    /// Exact inclusive upper bound on `lhs + rhs`, if finite.
    #[must_use]
    pub fn sum_upper_bound(&self, lhs: VarId, rhs: VarId) -> Option<i128> {
        self.pair_bound((lhs, rhs), neg_idx(lhs), pos_idx(rhs))
    }

    /// Exact inclusive upper bound on `-lhs - rhs`, if finite.
    #[must_use]
    pub fn neg_sum_upper_bound(&self, lhs: VarId, rhs: VarId) -> Option<i128> {
        self.pair_bound((lhs, rhs), pos_idx(lhs), neg_idx(rhs))
    }

    /// The closed matrix cell at `row, col` over two declared variables.
    fn pair_bound(&self, (lhs, rhs): (VarId, VarId), row: usize, col: usize) -> Option<i128> {
        let n = self.var_names.len();
        if lhs.0 >= n || rhs.0 >= n {
            return None;
        }
        let closed = self.closed();
        if closed.state == ClosureState::Bottom {
            return None;
        }
        closed.raw_get(closed.dim(), row, col)?.as_finite()
    }

    /// Convex-hull join (`self ⊔ other`) over matching variable layouts.
    pub fn join(&self, other: &Self) -> Result<Self, OctagonError> {
        self.check_compatible(other)?;
        if self.state == ClosureState::Bottom {
            return Ok(other.closed());
        }
        if other.state == ClosureState::Bottom {
            return Ok(self.closed());
        }
        let lhs = self.closed();
        let rhs = other.closed();
        let matrix = lhs
            .matrix
            .iter()
            .zip(&rhs.matrix)
            .map(|(a, b)| (*a).max(*b))
            .collect();
        let mut joined = Self {
            var_names: lhs.var_names,
            name_to_id: lhs.name_to_id,
            matrix,
            state: ClosureState::Open,
        };
        joined.close();
        Ok(joined)
    }

    /// Intersection meet (`self ⊓ other`) over matching variable layouts.
    pub fn meet(&self, other: &Self) -> Result<Self, OctagonError> {
        self.check_compatible(other)?;
        if self.state == ClosureState::Bottom || other.state == ClosureState::Bottom {
            let mut bot = self.clone();
            bot.mark_bottom();
            return Ok(bot);
        }
        let matrix = self
            .matrix
            .iter()
            .zip(&other.matrix)
            .map(|(a, b)| (*a).min(*b))
            .collect();
        let mut met = Self {
            var_names: self.var_names.clone(),
            name_to_id: self.name_to_id.clone(),
            matrix,
            state: ClosureState::Open,
        };
        met.close();
        Ok(met)
    }

    /// Standard octagon widening (`self ∇ next`).
    ///
    /// Keeps every bound in `self` that is not strictly weakened in `next` and
    /// drops strictly growing bounds to `+∞`. Deliberately leaves the result
    /// unclosed so repeated widening iterations (`x = x.widen(&next)`)
    /// terminate in at most `4n^2` steps (Miné 2006, §5.1). Queries such as
    /// [`Self::entails`], [`Self::lower_bound`], and [`Self::upper_bound`]
    /// transparently close on a copy without perturbing the widening chain.
    pub fn widen(&self, next: &Self) -> Result<Self, OctagonError> {
        self.check_compatible(next)?;
        if self.state == ClosureState::Bottom {
            return Ok(next.clone());
        }
        if next.state == ClosureState::Bottom {
            return Ok(self.clone());
        }
        let next_closed = next.closed();
        let matrix = self
            .matrix
            .iter()
            .zip(&next_closed.matrix)
            .map(|(old, new)| if *new <= *old { *old } else { Bound::PosInf })
            .collect();
        Ok(Self {
            var_names: self.var_names.clone(),
            name_to_id: self.name_to_id.clone(),
            matrix,
            state: ClosureState::Open,
        })
    }

    /// Compute an inductive overapproximation for repeatedly applied transitions.
    /// The transfer returns all one-step successors in the same variable layout.
    /// A finite iteration budget yields no claim until containment is established.
    ///
    /// # Errors
    /// The transfer fails or produces incompatible variables.
    pub fn widened_fixpoint(
        &self,
        max_steps: usize,
        mut transfer: impl FnMut(&Self) -> Result<Self, OctagonError>,
    ) -> Result<Option<Self>, OctagonError> {
        let mut current = self.clone();
        for _ in 0..max_steps {
            let successors = transfer(&current)?;
            let joined = current.join(&successors)?;
            if joined.semantically_eq(&current) {
                return Ok(Some(current));
            }
            current = current.widen(&joined)?;
        }
        Ok(None)
    }

    /// Returns whether two domains have identical tightly closed canonical
    /// matrices (semantic equivalence over integers).
    #[must_use]
    pub fn semantically_eq(&self, other: &Self) -> bool {
        if self.var_names != other.var_names {
            return false;
        }
        let lhs = self.closed();
        let rhs = other.closed();
        match (
            lhs.state == ClosureState::Bottom,
            rhs.state == ClosureState::Bottom,
        ) {
            (true, true) => true,
            (false, false) => lhs.matrix == rhs.matrix,
            (true, false) | (false, true) => false,
        }
    }

    /// Runs `O(n^3)` Floyd-Warshall shortest paths + integer tight closure.
    pub fn close(&mut self) {
        if self.state != ClosureState::Open {
            return;
        }
        let dim = self.dim();
        if dim == 0 {
            self.state = ClosureState::Closed;
            return;
        }
        self.floyd_warshall(dim);
        if !self.check_diagonals(dim) {
            self.mark_bottom();
            return;
        }
        if !self.tighten_unary_bounds(dim) {
            self.mark_bottom();
            return;
        }
        self.strengthen_pairwise_bounds(dim);
        self.enforce_coherence(dim);
        self.state = ClosureState::Closed;
    }

    fn floyd_warshall(&mut self, dim: usize) {
        for k in 0..dim {
            for i in 0..dim {
                let Some(mik) = self.raw_get(dim, i, k) else {
                    continue;
                };
                if mik == Bound::PosInf {
                    continue;
                }
                for j in 0..dim {
                    let Some(mkj) = self.raw_get(dim, k, j) else {
                        continue;
                    };
                    if mkj == Bound::PosInf {
                        continue;
                    }
                    self.tighten_cell(i, j, mik.saturating_add(mkj));
                }
            }
        }
    }

    fn check_diagonals(&mut self, dim: usize) -> bool {
        for i in 0..dim {
            if self
                .raw_get(dim, i, i)
                .is_some_and(|diag| diag < Bound::Finite(0))
            {
                return false;
            }
            set_in(&mut self.matrix, dim, i, i, Bound::Finite(0));
        }
        true
    }

    fn tighten_unary_bounds(&mut self, dim: usize) -> bool {
        for a in 0..dim {
            let b = bar(a);
            if let Some(val) = self.raw_get(dim, a, b) {
                set_in(&mut self.matrix, dim, a, b, val.tighten_even());
            }
        }
        for i in 0..self.var_names.len() {
            let p = pos_idx(VarId(i));
            let n = neg_idx(VarId(i));
            let lower_half = self
                .raw_get(dim, p, n)
                .unwrap_or(Bound::PosInf)
                .half_floor();
            let upper_half = self
                .raw_get(dim, n, p)
                .unwrap_or(Bound::PosInf)
                .half_floor();
            if lower_half.saturating_add(upper_half) < Bound::Finite(0) {
                return false;
            }
        }
        true
    }

    fn strengthen_pairwise_bounds(&mut self, dim: usize) {
        let half_from: Vec<Bound> = (0..dim)
            .map(|a| {
                self.raw_get(dim, a, bar(a))
                    .unwrap_or(Bound::PosInf)
                    .half_floor()
            })
            .collect();
        let half_to: Vec<Bound> = (0..dim)
            .map(|b| {
                self.raw_get(dim, bar(b), b)
                    .unwrap_or(Bound::PosInf)
                    .half_floor()
            })
            .collect();
        for a in 0..dim {
            let Some(&ha) = half_from.get(a) else {
                continue;
            };
            if ha == Bound::PosInf {
                continue;
            }
            for b in 0..dim {
                let Some(&hb) = half_to.get(b) else {
                    continue;
                };
                if hb == Bound::PosInf {
                    continue;
                }
                self.tighten_cell(a, b, ha.saturating_add(hb));
            }
        }
    }

    fn enforce_coherence(&mut self, dim: usize) {
        for a in 0..dim {
            for b in 0..dim {
                let coh_r = bar(b);
                let coh_c = bar(a);
                let ab = self.raw_get(dim, a, b).unwrap_or(Bound::PosInf);
                let ba = self.raw_get(dim, coh_r, coh_c).unwrap_or(Bound::PosInf);
                let best = ab.min(ba);
                set_in(&mut self.matrix, dim, a, b, best);
                set_in(&mut self.matrix, dim, coh_r, coh_c, best);
            }
        }
    }

    fn dim(&self) -> usize {
        self.var_names.len().saturating_mul(2)
    }

    fn raw_get(&self, dim: usize, row: usize, col: usize) -> Option<Bound> {
        let idx = row.checked_mul(dim)?.checked_add(col)?;
        self.matrix.get(idx).copied()
    }

    fn tighten_cell(&mut self, row: usize, col: usize, candidate: Bound) {
        let dim = self.dim();
        if let Some(current) = self.raw_get(dim, row, col)
            && candidate < current
        {
            set_in(&mut self.matrix, dim, row, col, candidate);
        }
    }

    pub(super) fn mark_bottom(&mut self) {
        self.state = ClosureState::Bottom;
        self.matrix.fill(Bound::PosInf);
    }

    fn validate_constraint(&self, constraint: OctagonConstraint) -> Result<(), OctagonError> {
        let n = self.var_names.len();
        let check = |v: VarId| {
            if v.0 < n {
                Ok(())
            } else {
                Err(OctagonError::UnknownVariable(v))
            }
        };
        match constraint {
            OctagonConstraint::UpperBound { var, .. }
            | OctagonConstraint::LowerBound { var, .. } => check(var),
            OctagonConstraint::DiffLe { lhs, rhs, .. }
            | OctagonConstraint::SumLe { lhs, rhs, .. }
            | OctagonConstraint::NegSumLe { lhs, rhs, .. }
            | OctagonConstraint::EqualOffset { lhs, rhs, .. } => {
                check(lhs)?;
                check(rhs)
            }
        }
    }

    fn check_compatible(&self, other: &Self) -> Result<(), OctagonError> {
        if self.var_names == other.var_names {
            Ok(())
        } else {
            Err(OctagonError::IncompatibleDimensions {
                lhs: self.var_names.len(),
                rhs: other.var_names.len(),
            })
        }
    }
}

const fn pos_idx(var: VarId) -> usize {
    var.0.saturating_mul(2)
}

const fn neg_idx(var: VarId) -> usize {
    var.0.saturating_mul(2).saturating_add(1)
}

const fn bar(idx: usize) -> usize {
    idx ^ 1
}

fn set_in(matrix: &mut [Bound], dim: usize, row: usize, col: usize, value: Bound) {
    if let Some(idx) = row.checked_mul(dim).and_then(|base| base.checked_add(col))
        && let Some(slot) = matrix.get_mut(idx)
    {
        *slot = value;
    }
}
