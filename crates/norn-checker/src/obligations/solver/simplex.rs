#![doc = " Exact-rational Dutertre–de Moura Simplex and provenance-tracked"]
#![doc = " Fourier-Motzkin fallback for [`super::farkas_certificate`]."]

use std::cmp::Ordering;
use std::collections::BTreeMap;

use crate::residual_slicer::{Certificate, LinearInequality};

use super::{MAX_CERT_COMPONENT, MAX_ROWS, format_integer_multipliers, gcd_i128};

#[doc = " Maximum Simplex pivots per feasibility check (Bland's rule guarantees termination)."]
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

pub(super) fn simplex_farkas(variables: usize, rows: &[LinearInequality]) -> SimplexVerdict {
    let m = rows.len();
    let n = variables;
    if m == 0 {
        return SimplexVerdict::Feasible;
    }
    let Some(total_vars) = n.checked_add(m) else {
        return SimplexVerdict::Aborted;
    };
    let mut tab: Vec<Vec<BigRat>> = Vec::with_capacity(m);
    let mut lower: Vec<Option<BigRat>> = vec![None; total_vars];
    for (row_idx, row) in rows.iter().enumerate() {
        let mut coeffs = Vec::with_capacity(n);
        for &c in &row.coefficients {
            coeffs.push(BigRat::from_int(i128::from(c)));
        }
        tab.push(coeffs);
        let Some(bound) = i128::from(row.constant).checked_neg() else {
            return SimplexVerdict::Aborted;
        };
        if let Some(slot) = lower.get_mut(n.saturating_add(row_idx)) {
            *slot = Some(BigRat::from_int(bound));
        }
    }
    let mut basic: Vec<usize> = (n..total_vars).collect();
    let mut non_basic: Vec<usize> = (0..n).collect();
    let mut beta: Vec<BigRat> = vec![BigRat::ZERO; total_vars];

    for _ in 0..MAX_SIMPLEX_PIVOTS {
        let mut leaving: Option<(usize, usize, BigRat)> = None;
        for (row_idx, &var) in basic.iter().enumerate() {
            let Some(bound) = lower.get(var).copied().flatten() else {
                continue;
            };
            let Some(&val) = beta.get(var) else {
                return SimplexVerdict::Aborted;
            };
            let Some(ord) = val.cmp_exact(bound) else {
                return SimplexVerdict::Aborted;
            };
            if ord == Ordering::Less && leaving.is_none_or(|(_, best_var, _)| var < best_var) {
                leaving = Some((row_idx, var, bound));
            }
        }
        let Some((pivot_row, leaving_var, target_bound)) = leaving else {
            return SimplexVerdict::Feasible;
        };

        let Some(row_coeffs) = tab.get(pivot_row) else {
            return SimplexVerdict::Aborted;
        };
        let mut entering: Option<(usize, usize)> = None;
        for (col_idx, &nb_var) in non_basic.iter().enumerate() {
            let Some(&coeff) = row_coeffs.get(col_idx) else {
                return SimplexVerdict::Aborted;
            };
            if coeff.num == 0 {
                continue;
            }
            let suitable = if nb_var < n || coeff.num > 0 {
                true
            } else {
                let Some(&val) = beta.get(nb_var) else {
                    return SimplexVerdict::Aborted;
                };
                let Some(nb_lo) = lower.get(nb_var).copied().flatten() else {
                    return SimplexVerdict::Aborted;
                };
                match val.cmp_exact(nb_lo) {
                    Some(Ordering::Greater) => true,
                    Some(Ordering::Less | Ordering::Equal) => false,
                    None => return SimplexVerdict::Aborted,
                }
            };
            if suitable && entering.is_none_or(|(_, best_var)| nb_var < best_var) {
                entering = Some((col_idx, nb_var));
            }
        }

        let Some((pivot_col, entering_var)) = entering else {
            return extract_simplex_farkas(n, m, leaving_var, row_coeffs, &non_basic);
        };

        if !simplex_pivot(
            &mut tab,
            &mut basic,
            &mut non_basic,
            &mut beta,
            (pivot_row, pivot_col),
            (leaving_var, entering_var),
            target_bound,
        ) {
            return SimplexVerdict::Aborted;
        }
    }
    SimplexVerdict::Aborted
}

fn extract_simplex_farkas(
    n: usize,
    m: usize,
    leaving_var: usize,
    row_coeffs: &[BigRat],
    non_basic: &[usize],
) -> SimplexVerdict {
    let mut weights = vec![BigRat::ZERO; m];
    let Some(leaving_row) = leaving_var.checked_sub(n) else {
        return SimplexVerdict::Aborted;
    };
    if let Some(slot) = weights.get_mut(leaving_row) {
        *slot = BigRat::ONE;
    }
    for (col_idx, &nb_var) in non_basic.iter().enumerate() {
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

fn simplex_pivot(
    tab: &mut [Vec<BigRat>],
    basic: &mut [usize],
    non_basic: &mut [usize],
    beta: &mut [BigRat],
    (pivot_row, pivot_col): (usize, usize),
    (leaving_var, entering_var): (usize, usize),
    target_bound: BigRat,
) -> bool {
    let Some(&pivot_coeff) = tab.get(pivot_row).and_then(|row| row.get(pivot_col)) else {
        return false;
    };
    let Some(&old_leaving) = beta.get(leaving_var) else {
        return false;
    };
    let Some(delta_leaving) = target_bound.sub(old_leaving) else {
        return false;
    };
    let Some(theta) = delta_leaving.div(pivot_coeff) else {
        return false;
    };
    let Some(entering_beta) = beta.get(entering_var).and_then(|v| v.add(theta)) else {
        return false;
    };
    if let Some(slot) = beta.get_mut(leaving_var) {
        *slot = target_bound;
    }
    if let Some(slot) = beta.get_mut(entering_var) {
        *slot = entering_beta;
    }
    for (r, &b_var) in basic.iter().enumerate() {
        if r == pivot_row {
            continue;
        }
        let Some(&col_coeff) = tab.get(r).and_then(|row| row.get(pivot_col)) else {
            return false;
        };
        if col_coeff.num == 0 {
            continue;
        }
        let Some(shift) = col_coeff.mul(theta) else {
            return false;
        };
        let Some(next) = beta.get(b_var).and_then(|v| v.add(shift)) else {
            return false;
        };
        if let Some(slot) = beta.get_mut(b_var) {
            *slot = next;
        }
    }
    let Some(inv) = BigRat::ONE.div(pivot_coeff) else {
        return false;
    };
    let Some(pivot_line) = tab.get_mut(pivot_row) else {
        return false;
    };
    let mut nonzero_pivot: Vec<(usize, BigRat)> = Vec::new();
    for (c, cell) in pivot_line.iter_mut().enumerate() {
        if c == pivot_col {
            *cell = inv;
        } else if cell.num != 0 {
            let Some(scaled) = cell.neg().and_then(|neg| neg.div(pivot_coeff)) else {
                return false;
            };
            *cell = scaled;
            nonzero_pivot.push((c, scaled));
        }
    }
    for (r, row) in tab.iter_mut().enumerate() {
        if r == pivot_row {
            continue;
        }
        let Some(&factor) = row.get(pivot_col) else {
            return false;
        };
        if factor.num == 0 {
            continue;
        }
        let Some(new_piv_cell) = factor.mul(inv) else {
            return false;
        };
        if let Some(cell) = row.get_mut(pivot_col) {
            *cell = new_piv_cell;
        }
        for &(c, piv) in &nonzero_pivot {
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
    if let Some(slot) = basic.get_mut(pivot_row) {
        *slot = entering_var;
    }
    if let Some(slot) = non_basic.get_mut(pivot_col) {
        *slot = leaving_var;
    }
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProvenanceRow {
    coefficients: Vec<i128>,
    constant: i128,
    #[doc = " Sparse sorted `(row_index, multiplier)` entries instead of dense `O(m)` vectors."]
    provenance: Vec<(usize, i128)>,
}

fn is_zero_contradiction(row: &ProvenanceRow) -> bool {
    row.constant < 0 && row.coefficients.iter().all(|v| *v == 0)
}

fn expand_sparse_provenance(sparse: &[(usize, i128)], num_rows: usize) -> Option<Certificate> {
    let mut dense = vec![0_i128; num_rows];
    for &(idx, val) in sparse {
        if let Some(slot) = dense.get_mut(idx) {
            *slot = val;
        }
    }
    format_integer_multipliers(&dense)
}

pub(super) fn fm_farkas(variables: usize, rows: &[LinearInequality]) -> Option<Certificate> {
    let num_rows = rows.len();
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
        for row in &current {
            if is_zero_contradiction(row) {
                return expand_sparse_provenance(&row.provenance, num_rows);
            }
        }
        let mut best_pos = 0_usize;
        let mut best_cost = usize::MAX;
        for (idx, &col) in remaining.iter().enumerate() {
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
        current = fm_eliminate(&current, column)?;
    }
    for row in &current {
        if is_zero_contradiction(row) {
            return expand_sparse_provenance(&row.provenance, num_rows);
        }
    }
    None
}

type DerivedMap = BTreeMap<(Vec<i128>, i128), Vec<(usize, i128)>>;

fn fm_eliminate(rows: &[ProvenanceRow], column: usize) -> Option<Vec<ProvenanceRow>> {
    let mut derived: DerivedMap = BTreeMap::new();
    let mut positive = Vec::new();
    let mut negative = Vec::new();
    for row in rows {
        let c = row.coefficients.get(column).copied().unwrap_or(0);
        match c.cmp(&0) {
            Ordering::Greater => positive.push((c, row)),
            Ordering::Less => negative.push((c, row)),
            Ordering::Equal => {
                derived
                    .entry((row.coefficients.clone(), row.constant))
                    .or_insert_with(|| row.provenance.clone());
            }
        }
    }
    for (p, upper) in &positive {
        for (n, lower) in &negative {
            let neg_n = n.checked_neg()?;
            let row = fm_combine(upper, neg_n, lower, *p)?;
            derived
                .entry((row.coefficients, row.constant))
                .or_insert(row.provenance);
            if derived.len() > MAX_ROWS {
                return None;
            }
        }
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
) -> Option<Vec<(usize, i128)>> {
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
) -> Option<ProvenanceRow> {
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
        )?,
    };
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
