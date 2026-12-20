use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use norn_core::TurnFuel;

use crate::residual_slicer::{Certificate, LinearInequality};

use super::{MAX_CERT_COMPONENT, MAX_ROWS, format_integer_multipliers, gcd_i128};

const MAX_SIMPLEX_PIVOTS: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BigRat {
    num: i128,
    den: i128,
}

impl BigRat {
    const ZERO: Self = Self { num: 0, den: 1 };
    const ONE: Self = Self { num: 1, den: 1 };

    const fn from_int(num: i128) -> Self {
        Self { num, den: 1 }
    }

    fn normalize(mut num: i128, mut den: i128) -> Option<Self> {
        if den == 0 {
            return None;
        }
        if den < 0 {
            num = num.checked_neg()?;
            den = den.checked_neg()?;
        }
        if num == 0 {
            return Some(Self::ZERO);
        }
        let g = gcd_i128(num.checked_abs()?, den);
        Some(Self {
            num: num.checked_div(g)?,
            den: den.checked_div(g)?,
        })
    }

    fn add(self, rhs: Self) -> Option<Self> {
        if self.num == 0 {
            return Some(rhs);
        }
        if rhs.num == 0 {
            return Some(self);
        }
        let g = gcd_i128(self.den, rhs.den);
        let lhs_scale = rhs.den.checked_div(g)?;
        let rhs_scale = self.den.checked_div(g)?;
        let num = self
            .num
            .checked_mul(lhs_scale)?
            .checked_add(rhs.num.checked_mul(rhs_scale)?)?;
        let den = self.den.checked_mul(lhs_scale)?;
        Self::normalize(num, den)
    }

    fn sub(self, rhs: Self) -> Option<Self> {
        self.add(rhs.neg()?)
    }

    fn neg(self) -> Option<Self> {
        Some(Self {
            num: self.num.checked_neg()?,
            den: self.den,
        })
    }

    fn mul(self, rhs: Self) -> Option<Self> {
        if self.num == 0 || rhs.num == 0 {
            return Some(Self::ZERO);
        }
        let g1 = gcd_i128(self.num.checked_abs()?, rhs.den);
        let g2 = gcd_i128(rhs.num.checked_abs()?, self.den);
        let num = self
            .num
            .checked_div(g1)?
            .checked_mul(rhs.num.checked_div(g2)?)?;
        let den = self
            .den
            .checked_div(g2)?
            .checked_mul(rhs.den.checked_div(g1)?)?;
        Self::normalize(num, den)
    }

    fn div(self, rhs: Self) -> Option<Self> {
        if rhs.num == 0 {
            return None;
        }
        self.mul(Self::normalize(rhs.den, rhs.num)?)
    }

    fn cmp_exact(self, rhs: Self) -> Option<Ordering> {
        let left = self.num.checked_mul(rhs.den)?;
        let right = rhs.num.checked_mul(self.den)?;
        Some(left.cmp(&right))
    }

    fn format_cert(self) -> Option<String> {
        if self.num < 0 || self.num > MAX_CERT_COMPONENT || self.den > MAX_CERT_COMPONENT {
            return None;
        }
        if self.den == 1 {
            Some(self.num.to_string())
        } else {
            Some(format!("{}/{}", self.num, self.den))
        }
    }
}

pub(super) enum SimplexVerdict {
    Feasible,
    Infeasible(Certificate),
    Aborted,
}

fn units(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

fn charge(fuel: &mut TurnFuel, cost: u64) -> bool {
    fuel.charge(cost).is_ok()
}

struct PivotTarget {
    row: usize,
    col: usize,
    leaving: usize,
    entering: usize,
    target_bound: BigRat,
}

enum LeavingSearch {
    Feasible,
    Found(usize, usize, BigRat),
    Aborted,
}

enum EnteringSearch {
    Unbounded,
    Found(usize, usize),
    Aborted,
}

struct SimplexTableau {
    variables: usize,
    tab: Vec<Vec<BigRat>>,
    lower: Vec<Option<BigRat>>,
    basic: Vec<usize>,
    non_basic: Vec<usize>,
    beta: Vec<BigRat>,
}

impl SimplexTableau {
    fn build(variables: usize, rows: &[LinearInequality], fuel: &mut TurnFuel) -> Option<Self> {
        let m = rows.len();
        let n = variables;
        let total_vars = n.checked_add(m)?;
        let init_cost = units(m)
            .saturating_mul(units(n))
            .saturating_add(units(total_vars).saturating_mul(3))
            .saturating_add(1);
        if !charge(fuel, init_cost) {
            return None;
        }
        let mut tab: Vec<Vec<BigRat>> = Vec::with_capacity(m);
        let mut lower: Vec<Option<BigRat>> = vec![None; total_vars];
        for (row_idx, row) in rows.iter().enumerate() {
            let extra = row.coefficients.len().saturating_sub(n);
            if extra > 0 && !charge(fuel, units(extra)) {
                return None;
            }
            let mut coeffs = Vec::with_capacity(n);
            for &c in &row.coefficients {
                coeffs.push(BigRat::from_int(i128::from(c)));
            }
            tab.push(coeffs);
            let bound = i128::from(row.constant).checked_neg()?;
            if let Some(slot) = lower.get_mut(n.saturating_add(row_idx)) {
                *slot = Some(BigRat::from_int(bound));
            }
        }
        let basic: Vec<usize> = (n..total_vars).collect();
        let non_basic: Vec<usize> = (0..n).collect();
        let beta: Vec<BigRat> = vec![BigRat::ZERO; total_vars];
        Some(Self {
            variables: n,
            tab,
            lower,
            basic,
            non_basic,
            beta,
        })
    }

    fn select_leaving(&self, fuel: &mut TurnFuel) -> LeavingSearch {
        if !charge(fuel, units(self.basic.len()).saturating_add(1)) {
            return LeavingSearch::Aborted;
        }
        let mut leaving: Option<(usize, usize, BigRat)> = None;
        for (row_idx, &var) in self.basic.iter().enumerate() {
            let Some(bound) = self.lower.get(var).copied().flatten() else {
                continue;
            };
            let Some(&val) = self.beta.get(var) else {
                return LeavingSearch::Aborted;
            };
            let Some(ord) = val.cmp_exact(bound) else {
                return LeavingSearch::Aborted;
            };
            if ord == Ordering::Less && leaving.is_none_or(|(_, best_var, _)| var < best_var) {
                leaving = Some((row_idx, var, bound));
            }
        }
        match leaving {
            Some((row_idx, var, bound)) => LeavingSearch::Found(row_idx, var, bound),
            None => LeavingSearch::Feasible,
        }
    }

    fn select_entering(&self, pivot_row: usize, fuel: &mut TurnFuel) -> EnteringSearch {
        if !charge(fuel, units(self.non_basic.len()).saturating_add(1)) {
            return EnteringSearch::Aborted;
        }
        let Some(row_coeffs) = self.tab.get(pivot_row) else {
            return EnteringSearch::Aborted;
        };
        let mut entering: Option<(usize, usize)> = None;
        for (col_idx, &nb_var) in self.non_basic.iter().enumerate() {
            let Some(&coeff) = row_coeffs.get(col_idx) else {
                return EnteringSearch::Aborted;
            };
            if coeff.num == 0 {
                continue;
            }
            let suitable = if nb_var < self.variables || coeff.num > 0 {
                true
            } else {
                let Some(&val) = self.beta.get(nb_var) else {
                    return EnteringSearch::Aborted;
                };
                let Some(nb_lo) = self.lower.get(nb_var).copied().flatten() else {
                    return EnteringSearch::Aborted;
                };
                match val.cmp_exact(nb_lo) {
                    Some(Ordering::Greater) => true,
                    Some(Ordering::Less | Ordering::Equal) => false,
                    None => return EnteringSearch::Aborted,
                }
            };
            if suitable && entering.is_none_or(|(_, best_var)| nb_var < best_var) {
                entering = Some((col_idx, nb_var));
            }
        }
        match entering {
            Some((col_idx, nb_var)) => EnteringSearch::Found(col_idx, nb_var),
            None => EnteringSearch::Unbounded,
        }
    }

    fn extract_farkas(
        &self,
        pivot_row: usize,
        leaving_var: usize,
        fuel: &mut TurnFuel,
    ) -> SimplexVerdict {
        let m = self.tab.len();
        let n = self.variables;
        let cost = units(m)
            .saturating_mul(2)
            .saturating_add(units(self.non_basic.len()))
            .saturating_add(1);
        if !charge(fuel, cost) {
            return SimplexVerdict::Aborted;
        }
        let Some(row_coeffs) = self.tab.get(pivot_row) else {
            return SimplexVerdict::Aborted;
        };
        let mut weights = vec![BigRat::ZERO; m];
        let Some(leaving_row) = leaving_var.checked_sub(n) else {
            return SimplexVerdict::Aborted;
        };
        if let Some(slot) = weights.get_mut(leaving_row) {
            *slot = BigRat::ONE;
        }
        for (col_idx, &nb_var) in self.non_basic.iter().enumerate() {
            let Some(&coeff) = row_coeffs.get(col_idx) else {
                return SimplexVerdict::Aborted;
            };
            if coeff.num < 0 {
                let Some(row_idx) = nb_var.checked_sub(n) else {
                    return SimplexVerdict::Aborted;
                };
                let Some(neg) = coeff.neg() else {
                    return SimplexVerdict::Aborted;
                };
                if let Some(slot) = weights.get_mut(row_idx) {
                    *slot = neg;
                }
            }
        }
        let Some(multipliers) = weights
            .iter()
            .map(|w| w.format_cert())
            .collect::<Option<Vec<_>>>()
        else {
            return SimplexVerdict::Aborted;
        };
        SimplexVerdict::Infeasible(Certificate::FarkasLra { multipliers })
    }

    fn pivot(&mut self, target: &PivotTarget, fuel: &mut TurnFuel) -> bool {
        let pivot_len = self.tab.get(target.row).map_or(0, Vec::len);
        let setup_cost = units(self.basic.len())
            .saturating_add(units(pivot_len))
            .saturating_add(1);
        if !charge(fuel, setup_cost) {
            return false;
        }
        let Some(&pivot_coeff) = self.tab.get(target.row).and_then(|row| row.get(target.col))
        else {
            return false;
        };
        let Some(&old_leaving) = self.beta.get(target.leaving) else {
            return false;
        };
        let Some(delta_leaving) = target.target_bound.sub(old_leaving) else {
            return false;
        };
        let Some(theta) = delta_leaving.div(pivot_coeff) else {
            return false;
        };
        let Some(entering_beta) = self.beta.get(target.entering).and_then(|v| v.add(theta)) else {
            return false;
        };
        if let Some(slot) = self.beta.get_mut(target.leaving) {
            *slot = target.target_bound;
        }
        if let Some(slot) = self.beta.get_mut(target.entering) {
            *slot = entering_beta;
        }
        for (r, &b_var) in self.basic.iter().enumerate() {
            if r == target.row {
                continue;
            }
            let Some(&col_coeff) = self.tab.get(r).and_then(|row| row.get(target.col)) else {
                return false;
            };
            if col_coeff.num == 0 {
                continue;
            }
            let Some(shift) = col_coeff.mul(theta) else {
                return false;
            };
            let Some(next) = self.beta.get(b_var).and_then(|v| v.add(shift)) else {
                return false;
            };
            if let Some(slot) = self.beta.get_mut(b_var) {
                *slot = next;
            }
        }
        let Some(inv) = BigRat::ONE.div(pivot_coeff) else {
            return false;
        };
        let Some(pivot_line) = self.tab.get_mut(target.row) else {
            return false;
        };
        let mut nonzero_pivot: Vec<(usize, BigRat)> = Vec::new();
        for (c, cell) in pivot_line.iter_mut().enumerate() {
            if c == target.col {
                *cell = inv;
            } else if cell.num != 0 {
                let Some(scaled) = cell.neg().and_then(|neg| neg.div(pivot_coeff)) else {
                    return false;
                };
                *cell = scaled;
                nonzero_pivot.push((c, scaled));
            }
        }
        if !self.eliminate_pivot_column(target.row, target.col, inv, &nonzero_pivot, fuel) {
            return false;
        }
        if let Some(slot) = self.basic.get_mut(target.row) {
            *slot = target.entering;
        }
        if let Some(slot) = self.non_basic.get_mut(target.col) {
            *slot = target.leaving;
        }
        true
    }

    fn eliminate_pivot_column(
        &mut self,
        pivot_row: usize,
        pivot_col: usize,
        inv: BigRat,
        nonzero_pivot: &[(usize, BigRat)],
        fuel: &mut TurnFuel,
    ) -> bool {
        if !charge(fuel, units(self.tab.len()).saturating_add(1)) {
            return false;
        }
        let row_cost = units(nonzero_pivot.len()).saturating_add(1);
        for (r, row) in self.tab.iter_mut().enumerate() {
            if r == pivot_row {
                continue;
            }
            let Some(&factor) = row.get(pivot_col) else {
                return false;
            };
            if factor.num == 0 {
                continue;
            }
            if !charge(fuel, row_cost) {
                return false;
            }
            let Some(new_piv_cell) = factor.mul(inv) else {
                return false;
            };
            if let Some(cell) = row.get_mut(pivot_col) {
                *cell = new_piv_cell;
            }
            for &(c, piv) in nonzero_pivot {
                let Some(cell) = row.get_mut(c) else {
                    return false;
                };
                let Some(prod) = factor.mul(piv) else {
                    return false;
                };
                let Some(sum) = cell.add(prod) else {
                    return false;
                };
                *cell = sum;
            }
        }
        true
    }
}

pub(super) fn simplex_farkas(
    variables: usize,
    rows: &[LinearInequality],
    fuel: &mut TurnFuel,
) -> SimplexVerdict {
    if rows.is_empty() {
        return if charge(fuel, 1) {
            SimplexVerdict::Feasible
        } else {
            SimplexVerdict::Aborted
        };
    }
    if !charge(fuel, 0) {
        return SimplexVerdict::Aborted;
    }
    let Some(mut tableau) = SimplexTableau::build(variables, rows, fuel) else {
        return SimplexVerdict::Aborted;
    };
    for _ in 0..MAX_SIMPLEX_PIVOTS {
        let (pivot_row, leaving_var, target_bound) = match tableau.select_leaving(fuel) {
            LeavingSearch::Feasible => return SimplexVerdict::Feasible,
            LeavingSearch::Found(row, var, bound) => (row, var, bound),
            LeavingSearch::Aborted => return SimplexVerdict::Aborted,
        };
        let (pivot_col, entering_var) = match tableau.select_entering(pivot_row, fuel) {
            EnteringSearch::Unbounded => {
                return tableau.extract_farkas(pivot_row, leaving_var, fuel);
            }
            EnteringSearch::Found(col, var) => (col, var),
            EnteringSearch::Aborted => return SimplexVerdict::Aborted,
        };
        let target = PivotTarget {
            row: pivot_row,
            col: pivot_col,
            leaving: leaving_var,
            entering: entering_var,
            target_bound,
        };
        if !tableau.pivot(&target, fuel) {
            return SimplexVerdict::Aborted;
        }
    }
    SimplexVerdict::Aborted
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProvenanceRow {
    coefficients: Vec<i128>,
    constant: i128,
    provenance: Vec<(usize, i128)>,
}

enum ZeroCheck {
    None,
    Done(Option<Certificate>),
}

fn check_zero_contradiction(
    rows: &[ProvenanceRow],
    num_rows: usize,
    fuel: &mut TurnFuel,
) -> ZeroCheck {
    if !charge(fuel, units(rows.len()).saturating_add(1)) {
        return ZeroCheck::Done(None);
    }
    for row in rows {
        if row.constant < 0 {
            if !charge(fuel, units(row.coefficients.len())) {
                return ZeroCheck::Done(None);
            }
            if row.coefficients.iter().all(|v| *v == 0) {
                return ZeroCheck::Done(expand_sparse_provenance(&row.provenance, num_rows, fuel));
            }
        }
    }
    ZeroCheck::None
}

fn expand_sparse_provenance(
    sparse: &[(usize, i128)],
    num_rows: usize,
    fuel: &mut TurnFuel,
) -> Option<Certificate> {
    let cost = units(num_rows)
        .saturating_add(units(sparse.len()))
        .saturating_add(1);
    if !charge(fuel, cost) {
        return None;
    }
    let mut dense = vec![0_i128; num_rows];
    for &(idx, val) in sparse {
        if let Some(slot) = dense.get_mut(idx) {
            *slot = val;
        }
    }
    format_integer_multipliers(&dense)
}

pub(super) fn fm_farkas(
    variables: usize,
    rows: &[LinearInequality],
    fuel: &mut TurnFuel,
) -> Option<Certificate> {
    let num_rows = rows.len();
    let header_cost = units(num_rows)
        .saturating_add(units(variables))
        .saturating_add(1);
    if !charge(fuel, header_cost) {
        return None;
    }
    let mut cell_cost = 0_u64;
    for row in rows {
        cell_cost = cell_cost.saturating_add(units(row.coefficients.len()).saturating_add(1));
    }
    if !charge(fuel, cell_cost) {
        return None;
    }
    let mut current: Vec<ProvenanceRow> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| ProvenanceRow {
            coefficients: row.coefficients.iter().copied().map(i128::from).collect(),
            constant: i128::from(row.constant),
            provenance: vec![(index, 1_i128)],
        })
        .collect();
    let mut remaining: Vec<usize> = (0..variables).collect();
    while !remaining.is_empty() {
        if let ZeroCheck::Done(result) = check_zero_contradiction(&current, num_rows, fuel) {
            return result;
        }
        let mut best_pos = 0_usize;
        let mut best_cost = usize::MAX;
        for (idx, &col) in remaining.iter().enumerate() {
            if !charge(fuel, units(current.len()).saturating_add(1)) {
                return None;
            }
            let (mut pos, mut neg) = (0_usize, 0_usize);
            for row in &current {
                match row.coefficients.get(col).copied().unwrap_or(0).cmp(&0) {
                    Ordering::Greater => pos = pos.saturating_add(1),
                    Ordering::Less => neg = neg.saturating_add(1),
                    Ordering::Equal => {}
                }
            }
            let cost = pos.saturating_mul(neg);
            if cost < best_cost {
                best_cost = cost;
                best_pos = idx;
            }
        }
        let column = remaining.swap_remove(best_pos);
        current = fm_eliminate(&current, column, fuel)?;
    }
    match check_zero_contradiction(&current, num_rows, fuel) {
        ZeroCheck::Done(result) => result,
        ZeroCheck::None => None,
    }
}

type DerivedMap = BTreeMap<(Vec<i128>, i128), Vec<(usize, i128)>>;

fn fm_eliminate(
    rows: &[ProvenanceRow],
    column: usize,
    fuel: &mut TurnFuel,
) -> Option<Vec<ProvenanceRow>> {
    if !charge(fuel, units(rows.len()).saturating_add(1)) {
        return None;
    }
    let mut derived: DerivedMap = BTreeMap::new();
    let mut positive = Vec::new();
    let mut negative = Vec::new();
    for row in rows {
        let c = row.coefficients.get(column).copied().unwrap_or(0);
        match c.cmp(&0) {
            Ordering::Greater => positive.push((c, row)),
            Ordering::Less => negative.push((c, row)),
            Ordering::Equal => {
                if !charge(fuel, units(row.coefficients.len()).saturating_add(1)) {
                    return None;
                }
                if let Entry::Vacant(slot) = derived.entry((row.coefficients.clone(), row.constant))
                {
                    if !charge(fuel, units(row.provenance.len()).saturating_add(1)) {
                        return None;
                    }
                    slot.insert(row.provenance.clone());
                }
            }
        }
    }
    for (p, upper) in &positive {
        for (n, lower) in &negative {
            if !charge(fuel, 1) {
                return None;
            }
            let neg_n = n.checked_neg()?;
            let row = fm_combine(upper, neg_n, lower, *p, fuel)?;
            if !charge(fuel, units(row.coefficients.len()).saturating_add(1)) {
                return None;
            }
            derived
                .entry((row.coefficients, row.constant))
                .or_insert(row.provenance);
            if derived.len() > MAX_ROWS {
                return None;
            }
        }
    }
    if !charge(fuel, units(derived.len()).saturating_add(1)) {
        return None;
    }
    Some(
        derived
            .into_iter()
            .map(|((coefficients, constant), provenance)| ProvenanceRow {
                coefficients,
                constant,
                provenance,
            })
            .collect(),
    )
}

fn mix_sparse_provenance(
    left: &[(usize, i128)],
    left_scale: i128,
    right: &[(usize, i128)],
    right_scale: i128,
    fuel: &mut TurnFuel,
) -> Option<Vec<(usize, i128)>> {
    let merge_cost = units(left.len())
        .saturating_add(units(right.len()))
        .saturating_add(1);
    if !charge(fuel, merge_cost) {
        return None;
    }
    let mut out = Vec::with_capacity(left.len().saturating_add(right.len()));
    let (mut i, mut j) = (0usize, 0usize);
    while let (Some(&(li, lv)), Some(&(ri, rv))) = (left.get(i), right.get(j)) {
        match li.cmp(&ri) {
            Ordering::Less => {
                let v = lv.checked_mul(left_scale)?;
                if v != 0 {
                    out.push((li, v));
                }
                i = i.saturating_add(1);
            }
            Ordering::Greater => {
                let v = rv.checked_mul(right_scale)?;
                if v != 0 {
                    out.push((ri, v));
                }
                j = j.saturating_add(1);
            }
            Ordering::Equal => {
                let v = lv
                    .checked_mul(left_scale)?
                    .checked_add(rv.checked_mul(right_scale)?)?;
                if v != 0 {
                    out.push((li, v));
                }
                i = i.saturating_add(1);
                j = j.saturating_add(1);
            }
        }
    }
    for &(li, lv) in left.get(i..).unwrap_or(&[]) {
        let v = lv.checked_mul(left_scale)?;
        if v != 0 {
            out.push((li, v));
        }
    }
    for &(ri, rv) in right.get(j..).unwrap_or(&[]) {
        let v = rv.checked_mul(right_scale)?;
        if v != 0 {
            out.push((ri, v));
        }
    }
    Some(out)
}

fn fm_combine(
    left: &ProvenanceRow,
    left_scale: i128,
    right: &ProvenanceRow,
    right_scale: i128,
    fuel: &mut TurnFuel,
) -> Option<ProvenanceRow> {
    let coeff_len = left.coefficients.len().min(right.coefficients.len());
    if !charge(fuel, units(coeff_len).saturating_add(1)) {
        return None;
    }
    let coefficients: Vec<i128> = left
        .coefficients
        .iter()
        .zip(&right.coefficients)
        .map(|(x, y)| {
            x.checked_mul(left_scale)?
                .checked_add(y.checked_mul(right_scale)?)
        })
        .collect::<Option<_>>()?;
    let constant = left
        .constant
        .checked_mul(left_scale)?
        .checked_add(right.constant.checked_mul(right_scale)?)?;
    let mut row = ProvenanceRow {
        coefficients,
        constant,
        provenance: mix_sparse_provenance(
            &left.provenance,
            left_scale,
            &right.provenance,
            right_scale,
            fuel,
        )?,
    };
    let reduce_cost = units(row.coefficients.len())
        .saturating_add(units(row.provenance.len()))
        .saturating_add(1);
    if !charge(fuel, reduce_cost) {
        return None;
    }
    let divisor = row
        .coefficients
        .iter()
        .copied()
        .chain(row.provenance.iter().map(|&(_, v)| v))
        .chain(std::iter::once(row.constant))
        .try_fold(0_i128, |acc, value| {
            Some(gcd_i128(acc, value.checked_abs()?))
        })?;
    if divisor > 1 {
        for value in row
            .coefficients
            .iter_mut()
            .chain(row.provenance.iter_mut().map(|(_, v)| v))
            .chain(std::iter::once(&mut row.constant))
        {
            *value = value.checked_div(divisor)?;
        }
    }
    Some(row)
}

#[cfg(test)]
mod meter_tests;
