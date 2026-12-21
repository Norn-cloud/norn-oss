mod core_program;
mod simplex;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;

use crate::residual_slicer::{
    BoundCertificate, CertBudget, CertError, CertGoal, Certificate, LawSite, LinearInequality,
    Obligation, VerifiedCertificate,
};

pub use core_program::{CoreProofOutcome, prove_core_program};
pub(crate) use core_program::{numeric_domain_fits_certificate, prove_core_program_metered};

pub(crate) const BUDGET: &str = "linear work budget exhausted";

pub(super) const MAX_ROWS: usize = 4_096;
const MAX_OCTAGON_VARS: usize = 128;
pub(super) const MAX_CERT_COMPONENT: i128 = 0x7fff_ffff_ffff_ffff;

fn debit(fuel: &mut TurnFuel, count: usize) -> Result<(), String> {
    fuel.charge(u64::try_from(count).unwrap_or(u64::MAX))
        .map_err(|_err| BUDGET.to_owned())
}

fn bounded<T>(
    fuel: &mut TurnFuel,
    limit: u64,
    run: impl FnOnce(&mut TurnFuel) -> Result<T, String>,
) -> Result<T, String> {
    if fuel.remaining() <= limit {
        return run(fuel);
    }
    let mut local = TurnFuel::new(limit);
    let result = run(&mut local);
    fuel.charge(local.spent())
        .map_err(|_err| BUDGET.to_owned())?;
    result
}

#[must_use]
pub(crate) fn gcd_u128(left: i128, right: u128) -> i128 {
    let (mut a, mut b) = (left.unsigned_abs(), right);
    while b != 0 {
        let rest = a.checked_rem(b).unwrap_or(0);
        a = b;
        b = rest;
    }
    i128::try_from(a).unwrap_or(1)
}

#[must_use]
pub(crate) fn gcd_i128(mut a: i128, mut b: i128) -> i128 {
    while let Some(remainder) = a.checked_rem(b) {
        a = b;
        b = remainder;
    }
    a.checked_abs().unwrap_or(1)
}

#[must_use]
pub(crate) fn div_floor(num: i128, den: i128) -> Option<i128> {
    if den <= 0 {
        return None;
    }
    num.checked_div_euclid(den)
}

#[must_use]
pub(crate) fn div_ceil(num: i128, den: i128) -> Option<i128> {
    if den <= 0 {
        return None;
    }
    let q = num.checked_div_euclid(den)?;
    let r = num.checked_rem_euclid(den)?;
    if r == 0 { Some(q) } else { q.checked_add(1) }
}

pub(super) fn overflow() -> String {
    "linear arithmetic overflow".to_owned()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Affine {
    pub(crate) constant: i128,
    pub(crate) terms: BTreeMap<usize, i128>,
}

impl Affine {
    #[must_use]
    pub(crate) const fn constant(value: i128) -> Self {
        Self {
            constant: value,
            terms: BTreeMap::new(),
        }
    }

    pub(crate) fn add_scaled(&self, other: &Self, factor: i128) -> Result<Self, String> {
        let mut result = self.clone();
        result.constant = other
            .constant
            .checked_mul(factor)
            .and_then(|value| value.checked_add(result.constant))
            .ok_or_else(overflow)?;
        for (slot, coefficient) in &other.terms {
            let value = coefficient
                .checked_mul(factor)
                .and_then(|value| value.checked_add(result.terms.get(slot).copied().unwrap_or(0)))
                .ok_or_else(overflow)?;
            if value == 0 {
                result.terms.remove(slot);
            } else {
                result.terms.insert(*slot, value);
            }
        }
        Ok(result)
    }

    pub(crate) fn scale(&self, factor: i128) -> Result<Self, String> {
        Self::default().add_scaled(self, factor)
    }

    pub(crate) fn shift(&self, delta: i128) -> Result<Self, String> {
        self.add_scaled(&Self::constant(delta), 1)
    }

    #[must_use]
    pub(crate) fn reduce(mut self) -> Self {
        let divisor = self
            .terms
            .values()
            .fold(gcd_u128(0, self.constant.unsigned_abs()), |acc, value| {
                gcd_u128(acc, value.unsigned_abs())
            });
        if divisor > 1 {
            for value in self.terms.values_mut() {
                *value = value.checked_div(divisor).unwrap_or(*value);
            }
            self.constant = self.constant.checked_div(divisor).unwrap_or(self.constant);
        }
        self
    }

    #[must_use]
    pub(crate) fn tighten(mut self) -> Self {
        let divisor = self
            .terms
            .values()
            .fold(0_i128, |acc, value| gcd_u128(acc, value.unsigned_abs()));
        if divisor > 1 {
            for value in self.terms.values_mut() {
                *value = value.checked_div(divisor).unwrap_or(*value);
            }
            self.constant = div_ceil(self.constant, divisor).unwrap_or(self.constant);
        }
        self
    }

    #[must_use]
    pub(crate) fn is_infeasible_constant(&self) -> bool {
        self.terms.is_empty() && self.constant > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalContext {
    pub definition_digest: [u8; 32],
    pub frame_assumptions_digest: [u8; 32],
    pub semantics_version: u32,
    pub arithmetic_scale: u32,
}

impl GoalContext {
    #[must_use]
    pub fn for_site(site: &LawSite, semantics_version: u32, arithmetic_scale: u32) -> Self {
        Self {
            definition_digest: site.definition_digest(),
            frame_assumptions_digest: site.writer_set_digest,
            semantics_version,
            arithmetic_scale,
        }
    }

    #[must_use]
    pub fn goal(&self, obligation: Obligation) -> CertGoal {
        CertGoal::new(
            self.definition_digest,
            self.frame_assumptions_digest,
            self.semantics_version,
            self.arithmetic_scale,
            obligation,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FarkasFailure {
    NoCertificate,
    Rejected(CertError),
}

#[derive(Debug, Clone, Copy)]
struct OctEdge {
    from: usize,
    to: usize,
    weight: i128,
    row: usize,
    scale: i128,
}

enum OctRowEncode {
    ConstantContradiction,
    Encoded,
    Skipped,
}

fn encode_octagonal_row(
    row_idx: usize,
    row: &LinearInequality,
    edges: &mut Vec<OctEdge>,
) -> OctRowEncode {
    let mut nonzero = [(0_usize, 0_i128); 2];
    let mut count = 0_usize;
    for (col, &coeff) in row.coefficients.iter().enumerate() {
        if coeff == 0 {
            continue;
        }
        if let Some(slot) = nonzero.get_mut(count) {
            *slot = (col, i128::from(coeff));
            count = count.saturating_add(1);
        } else {
            return OctRowEncode::Skipped;
        }
    }
    let rhs = i128::from(row.constant);
    match count {
        0 => {
            if rhs < 0 {
                OctRowEncode::ConstantContradiction
            } else {
                OctRowEncode::Encoded
            }
        }
        1 => {
            let [(var, coeff), _] = nonzero;
            let Some(pos) = var.checked_mul(2) else {
                return OctRowEncode::Skipped;
            };
            let Some(neg) = pos.checked_add(1) else {
                return OctRowEncode::Skipped;
            };
            let (from, to, scale, weight) = match coeff {
                -1 => (neg, pos, 2, rhs.checked_mul(2)),
                1 => (pos, neg, 2, rhs.checked_mul(2)),
                -2 => (neg, pos, 1, Some(rhs)),
                2 => (pos, neg, 1, Some(rhs)),
                _ => return OctRowEncode::Skipped,
            };
            let Some(weight) = weight else {
                return OctRowEncode::Skipped;
            };
            edges.push(OctEdge {
                from,
                to,
                weight,
                row: row_idx,
                scale,
            });
            OctRowEncode::Encoded
        }
        2 => {
            let [(va, ca), (vb, cb)] = nonzero;
            if ca.unsigned_abs() != 1 || cb.unsigned_abs() != 1 {
                return OctRowEncode::Skipped;
            }
            let (Some(pa), Some(pb)) = (va.checked_mul(2), vb.checked_mul(2)) else {
                return OctRowEncode::Skipped;
            };
            let (Some(na), Some(nb)) = (pa.checked_add(1), pb.checked_add(1)) else {
                return OctRowEncode::Skipped;
            };
            let (e1, e2) = match (ca, cb) {
                (-1, 1) => ((pb, pa), (na, nb)),
                (1, -1) => ((pa, pb), (nb, na)),
                (-1, -1) => ((nb, pa), (na, pb)),
                (1, 1) => ((pb, na), (pa, nb)),
                _ => return OctRowEncode::Skipped,
            };
            for (from, to) in [e1, e2] {
                edges.push(OctEdge {
                    from,
                    to,
                    weight: rhs,
                    row: row_idx,
                    scale: 1,
                });
            }
            OctRowEncode::Encoded
        }
        _ => OctRowEncode::Skipped,
    }
}

pub(super) fn format_integer_multipliers(raw: &[i128]) -> Option<Certificate> {
    let divisor = raw.iter().try_fold(0_i128, |acc, value| {
        Some(gcd_i128(acc, value.checked_abs()?))
    })?;
    let mut multipliers = Vec::with_capacity(raw.len());
    for &value in raw {
        let reduced = if divisor > 1 {
            value.checked_div(divisor)?
        } else {
            value
        };
        let multiplier = i64::try_from(reduced).ok().filter(|v| *v >= 0)?;
        multipliers.push(multiplier.to_string());
    }
    Some(Certificate::FarkasLra { multipliers })
}

fn octagon_farkas(
    variables: usize,
    rows: &[LinearInequality],
    fuel: &mut TurnFuel,
) -> Option<Certificate> {
    let mut edges = Vec::with_capacity(rows.len().saturating_mul(2));
    for (index, row) in rows.iter().enumerate() {
        if matches!(
            encode_octagonal_row(index, row, &mut edges),
            OctRowEncode::ConstantContradiction
        ) {
            let mut raw = vec![0_i128; rows.len()];
            if let Some(cell) = raw.get_mut(index) {
                *cell = 1;
            }
            return format_integer_multipliers(&raw);
        }
    }
    if variables == 0 || variables > MAX_OCTAGON_VARS || edges.is_empty() {
        return None;
    }
    let nodes = variables.checked_mul(2)?;
    debit(fuel, nodes.saturating_mul(2)).ok()?;
    let mut dist = vec![0_i128; nodes];
    let mut pred: Vec<Option<usize>> = vec![None; nodes];
    let mut relaxed_node = None;
    for round in 0..=nodes {
        debit(fuel, edges.len()).ok()?;
        relaxed_node = None;
        for (edge_idx, edge) in edges.iter().enumerate() {
            let Some(&du) = dist.get(edge.from) else {
                continue;
            };
            let cand = du.checked_add(edge.weight)?;
            let Some(dv) = dist.get_mut(edge.to) else {
                continue;
            };
            if cand < *dv {
                *dv = cand;
                if let Some(slot) = pred.get_mut(edge.to) {
                    *slot = Some(edge_idx);
                }
                relaxed_node = Some(edge.to);
            }
        }
        relaxed_node?;
        if round == nodes {
            break;
        }
    }
    debit(fuel, nodes.saturating_mul(2).saturating_add(rows.len())).ok()?;
    let mut cursor = relaxed_node?;
    for _ in 0..nodes {
        let edge_idx = pred.get(cursor).copied().flatten()?;
        cursor = edges.get(edge_idx)?.from;
    }
    let start = cursor;
    let mut multipliers = vec![0_i128; rows.len()];
    let mut total_weight = 0_i128;
    for _ in 0..=nodes {
        let edge_idx = pred.get(cursor).copied().flatten()?;
        let edge = edges.get(edge_idx)?;
        total_weight = total_weight.checked_add(edge.weight)?;
        let cell = multipliers.get_mut(edge.row)?;
        *cell = cell.checked_add(edge.scale)?;
        cursor = edge.from;
        if cursor == start {
            break;
        }
    }
    if cursor != start || total_weight >= 0 {
        return None;
    }
    format_integer_multipliers(&multipliers)
}

#[must_use]
pub fn farkas_certificate(variables: u32, rows: &[LinearInequality]) -> Option<Certificate> {
    let mut fuel = TurnFuel::new(CertBudget::default().steps);
    metered_farkas(variables, rows, &mut fuel).ok().flatten()
}

fn metered_farkas(
    variables: u32,
    rows: &[LinearInequality],
    fuel: &mut TurnFuel,
) -> Result<Option<Certificate>, String> {
    let columns = usize::try_from(variables).map_err(|_err| overflow())?;
    debit(fuel, rows.len().saturating_mul(columns.saturating_add(1)))?;
    if rows.iter().any(|row| row.coefficients.len() != columns) {
        return Ok(None);
    }
    let octagon = octagon_farkas(columns, rows, fuel);
    debit(fuel, 0)?;
    if octagon.is_some() {
        return Ok(octagon);
    }
    let verdict = simplex::simplex_farkas(columns, rows, fuel);
    debit(fuel, 0)?;
    let result = match verdict {
        simplex::SimplexVerdict::Infeasible(cert) => Some(cert),
        simplex::SimplexVerdict::Feasible => None,
        simplex::SimplexVerdict::Aborted => simplex::fm_farkas(columns, rows, fuel),
    };
    debit(fuel, 0)?;
    Ok(result)
}

pub fn certify_infeasible(
    context: &GoalContext,
    variables: u32,
    rows: &[LinearInequality],
    budget: &CertBudget,
) -> Result<VerifiedCertificate, FarkasFailure> {
    let mut fuel = TurnFuel::new(budget.steps);
    let certificate = metered_farkas(variables, rows, &mut fuel)
        .map_err(|_err| FarkasFailure::NoCertificate)?
        .ok_or(FarkasFailure::NoCertificate)?;
    verify_infeasible(context, variables, rows, certificate, budget)
        .map_err(FarkasFailure::Rejected)
}

fn verify_infeasible(
    context: &GoalContext,
    variables: u32,
    rows: &[LinearInequality],
    certificate: Certificate,
    budget: &CertBudget,
) -> Result<VerifiedCertificate, CertError> {
    let goal = context.goal(Obligation::LinearInfeasible {
        variables,
        inequalities: rows.to_vec(),
    });
    let bound = BoundCertificate {
        binding: goal.binding(),
        certificate,
    };
    norn_cert::verify(&goal, &bound, budget)
}

type EliminationHistory = Vec<(usize, Vec<Affine>)>;

fn eliminate_conjunction(
    constraints: &BTreeSet<Affine>,
    work: &mut TurnFuel,
) -> Result<Option<EliminationHistory>, String> {
    debit(work, constraints.len())?;
    let mut current: BTreeSet<Affine> = BTreeSet::new();
    for constraint in constraints {
        debit(work, constraint.terms.len())?;
        let reduced = constraint.clone().reduce();
        if reduced.is_infeasible_constant() {
            return Ok(None);
        }
        current.insert(reduced);
    }
    let mut history = Vec::new();
    loop {
        debit(work, current.len().saturating_add(1))?;
        let mut counts: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
        for constraint in &current {
            debit(work, constraint.terms.len())?;
            for (&slot, &coeff) in &constraint.terms {
                let entry = counts.entry(slot).or_default();
                match coeff.cmp(&0) {
                    Ordering::Greater => entry.0 = entry.0.saturating_add(1),
                    Ordering::Less => entry.1 = entry.1.saturating_add(1),
                    Ordering::Equal => {}
                }
            }
        }
        let Some((variable, _)) = counts
            .into_iter()
            .min_by_key(|(_, (pos, neg))| pos.saturating_mul(*neg))
        else {
            return Ok(Some(history));
        };
        let mut active = Vec::new();
        let mut next = BTreeSet::new();
        let (mut positive, mut negative) = (Vec::new(), Vec::new());
        for constraint in current {
            let coeff = constraint.terms.get(&variable).copied().unwrap_or(0);
            match coeff.cmp(&0) {
                Ordering::Greater => {
                    active.push(constraint.clone());
                    positive.push((coeff, constraint));
                }
                Ordering::Less => {
                    active.push(constraint.clone());
                    negative.push((coeff, constraint));
                }
                Ordering::Equal => {
                    next.insert(constraint);
                }
            }
        }
        history.push((variable, active));
        for (p, upper) in &positive {
            for (n, lower) in &negative {
                debit(work, upper.terms.len().saturating_add(lower.terms.len()))?;
                let combined = upper
                    .scale(n.checked_neg().ok_or_else(overflow)?)?
                    .add_scaled(lower, *p)?
                    .reduce();
                if combined.is_infeasible_constant() {
                    return Ok(None);
                }
                next.insert(combined);
                if next.len() > MAX_ROWS {
                    return Err("elimination constraint budget".into());
                }
            }
        }
        current = next;
    }
}

fn choose_value_in_range(lo: i128, hi: i128) -> i128 {
    if (lo..=hi).contains(&0) {
        0
    } else if lo > 0 {
        lo
    } else {
        hi
    }
}

fn back_substitute_integer_witness(
    history: EliminationHistory,
    num_vars: usize,
    bounds: &[(i128, i128)],
) -> Option<Vec<i128>> {
    let mut values = vec![0_i128; num_vars];
    for (slot, (lo, hi)) in bounds.iter().enumerate() {
        if let Some(cell) = values.get_mut(slot) {
            *cell = 0_i128.clamp(*lo, *hi);
        }
    }
    for (variable, constraints) in history.into_iter().rev() {
        let (mut lo, mut hi) = bounds
            .get(variable)
            .copied()
            .unwrap_or((-1_000_000_000, 1_000_000_000));
        for constraint in &constraints {
            let coeff = constraint.terms.get(&variable).copied().unwrap_or(0);
            if coeff == 0 {
                continue;
            }
            let mut rest = constraint.constant;
            for (&slot, &other_coeff) in &constraint.terms {
                if slot == variable {
                    continue;
                }
                let val = values.get(slot).copied().unwrap_or(0);
                rest = rest.checked_add(other_coeff.checked_mul(val)?)?;
            }
            if coeff > 0 {
                let bound = div_floor(rest.checked_neg()?, coeff)?;
                hi = hi.min(bound);
            } else {
                let bound = div_ceil(rest, coeff.checked_neg()?)?;
                lo = lo.max(bound);
            }
        }
        if lo > hi {
            return None;
        }
        let chosen = choose_value_in_range(lo, hi);
        if let Some(cell) = values.get_mut(variable) {
            *cell = chosen;
        }
    }
    Some(values)
}

pub(crate) enum WitnessOutcome {
    Infeasible,
    Open(Option<Vec<i128>>),
}

pub(crate) fn decide_and_extract_integer_witness(
    disjunct: &BTreeSet<Affine>,
    num_vars: usize,
    bounds: &[(i128, i128)],
    work: &mut TurnFuel,
) -> Result<WitnessOutcome, String> {
    match eliminate_conjunction(disjunct, work)? {
        None => Ok(WitnessOutcome::Infeasible),
        Some(history) => {
            debit(work, num_vars.saturating_add(bounds.len()))?;
            for (_, constraints) in &history {
                debit(work, constraints.len().saturating_add(1))?;
                for constraint in constraints {
                    debit(work, constraint.terms.len())?;
                }
            }
            Ok(WitnessOutcome::Open(back_substitute_integer_witness(
                history, num_vars, bounds,
            )))
        }
    }
}
