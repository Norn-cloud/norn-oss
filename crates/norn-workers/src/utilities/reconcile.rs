use std::cmp::Reverse;
use std::collections::BTreeMap;

use microlp::{
    ComparisonOp, OptimizationDirection, Problem, SolutionStatus, SolveOptions, SolveOutcome,
};
use serde::{Deserialize, Serialize};

use crate::{EvidenceProvenance, Result, ResultExt as _, WorkerError, canonical_json, invalid};

const MAX_SIDE: usize = 10;
const MAX_LINES: usize = 18;
const MAX_CANDIDATES: usize = 4096;
const MAX_AMOUNT: u32 = 1_000_000_000;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub id: String,
    /// Positive minor units. Supply one currency per calculation.
    pub amount: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Match {
    pub invoices: Vec<String>,
    pub payments: Vec<String>,
    pub invoice_total: u64,
    pub payment_total: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Optimality {
    /// Common volume matched by the disjoint groups, in minor units.
    pub matched_minor_units: u64,
    pub absolute_group_variance: u64,
    pub groups: usize,
    /// Number of feasible group candidates considered by the integer certificate.
    pub candidates: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Reconciliation {
    pub matches: Vec<Match>,
    pub unmatched_invoices: Vec<Line>,
    pub unmatched_payments: Vec<Line>,
    /// Total invoice amount minus total payment amount, including unmatched lines.
    pub net_variance: i64,
    pub optimality: Optimality,
    pub source: EvidenceProvenance,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Subset {
    pub lines: Vec<Line>,
    pub amount: u64,
    pub residual: u64,
    pub source: EvidenceProvenance,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Score {
    volume: u64,
    variance: Reverse<u64>,
    groups: usize,
}

#[derive(Clone, Copy)]
struct Group {
    mask: u32,
    invoice: u64,
    payment: u64,
}

impl Score {
    fn include(self, group: Group) -> Self {
        Self {
            volume: self.volume.saturating_add(group.invoice.min(group.payment)),
            variance: Reverse(
                self.variance
                    .0
                    .saturating_add(group.invoice.abs_diff(group.payment)),
            ),
            groups: self.groups.saturating_add(1),
        }
    }
}

/// Find the maximum subset sum at or below the target, breaking ties by the
/// stable sorted source IDs. The MILP result is checked against exhaustive sums.
pub fn subset_sum(lines: &[Line], target: u32) -> Result<Subset> {
    let lines = ordered(lines, MAX_LINES.min(16))?;
    let mut model = Problem::new(OptimizationDirection::Maximize);
    let variables: Vec<_> = lines
        .iter()
        .map(|line| model.add_binary_var(f64::from(line.amount)))
        .collect();
    model.add_constraint(
        variables
            .iter()
            .zip(&lines)
            .map(|(&var, line)| (var, f64::from(line.amount))),
        ComparisonOp::Le,
        f64::from(target),
    );
    let solver = optimum(&model)?;
    let (mask, amount) = subsets(&lines)
        .into_iter()
        .filter(|(_, amount)| *amount <= u64::from(target))
        .max_by_key(|(mask, amount)| (*amount, Reverse(*mask)))
        .unwrap_or_default();
    if let Some(solution) = solver {
        let volume: u64 = variables
            .iter()
            .zip(&lines)
            .filter(|(var, _)| solution.var_value(**var) > 0.5)
            .map(|(_, line)| u64::from(line.amount))
            .sum();
        if volume != amount {
            return Err(WorkerError::Integrity(
                "subset MILP disagrees with exact optimum",
            ));
        }
    }
    let source = fingerprint(&(&lines, target))?;
    Ok(Subset {
        lines: selected(&lines, mask).cloned().collect(),
        amount,
        residual: u64::from(target).saturating_sub(amount),
        source,
    })
}

/// Match disjoint 1:1, 1:N, and N:M groups within an absolute minor-unit
/// tolerance. The objective maximizes settled volume, minimizes the sum of
/// absolute group variances, then favors more independently balanced groups.
pub fn reconcile(invoices: &[Line], payments: &[Line], tolerance: u32) -> Result<Reconciliation> {
    let invoices = ordered(invoices, MAX_SIDE)?;
    let payments = ordered(payments, MAX_SIDE)?;
    let count = invoices.len().saturating_add(payments.len());
    if count > MAX_LINES {
        return Err(WorkerError::Limit("reconciliation lines"));
    }
    let groups = candidates(&invoices, &payments, tolerance)?;
    let model = model(&groups, count)?;
    let solver = optimum(&model.0)?;
    let all = bit(count).saturating_sub(1);
    let mut cache = BTreeMap::new();
    let mut by_line = vec![Vec::new(); count];
    for (index, group) in groups.iter().enumerate() {
        for (line, candidates) in by_line.iter_mut().enumerate() {
            if group.mask & bit(line) != 0 {
                candidates.push(index);
            }
        }
    }
    let score = certify(all, &groups, &by_line, &mut cache);
    if let Some(solution) = solver {
        let verified = model
            .1
            .iter()
            .zip(&groups)
            .filter(|(var, _)| solution.var_value(**var) > 0.5)
            .try_fold((0, 0_u64), |(used, total), (_, group)| {
                if used & group.mask != 0 {
                    return Err(WorkerError::Integrity("overlapping MILP groups"));
                }
                Ok((
                    used | group.mask,
                    total.saturating_add(group.invoice.min(group.payment)),
                ))
            })?;
        if verified.1 != score.volume {
            return Err(WorkerError::Integrity(
                "reconciliation MILP disagrees with exact optimum",
            ));
        }
    }
    let mut available = all;
    let mut used_lines = 0;
    let mut matches = Vec::new();
    while available != 0 {
        if let Some(group) = cache
            .get(&available)
            .and_then(|(_, index)| index.and_then(|index| groups.get(index)))
        {
            used_lines |= group.mask;
            available &= !group.mask;
            let ids = |lines: &[Line], mask| {
                selected(lines, mask)
                    .map(|line| line.id.clone())
                    .collect::<Vec<_>>()
            };
            matches.push(Match {
                invoices: ids(&invoices, group.mask),
                payments: ids(&payments, group.mask >> invoices.len()),
                invoice_total: group.invoice,
                payment_total: group.payment,
            });
        } else {
            available &= available.saturating_sub(1);
        }
    }
    let total = |lines: &[Line]| lines.iter().map(|line| i64::from(line.amount)).sum::<i64>();
    Ok(Reconciliation {
        net_variance: total(&invoices).saturating_sub(total(&payments)),
        unmatched_invoices: selected(&invoices, !used_lines).cloned().collect(),
        unmatched_payments: selected(&payments, !(used_lines >> invoices.len()))
            .cloned()
            .collect(),
        matches,
        optimality: Optimality {
            matched_minor_units: score.volume,
            absolute_group_variance: score.variance.0,
            groups: score.groups,
            candidates: groups.len(),
        },
        source: fingerprint(&(&invoices, &payments, tolerance))?,
    })
}

fn ordered(lines: &[Line], max: usize) -> Result<Vec<Line>> {
    if lines.len() > max {
        return Err(WorkerError::Limit("reconciliation side"));
    }
    let mut lines = lines.to_vec();
    lines.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    if lines
        .iter()
        .any(|line| line.id.is_empty() || line.amount == 0 || line.amount > MAX_AMOUNT)
        || lines
            .windows(2)
            .any(|line| matches!(line, [a, b] if a.id == b.id))
    {
        return Err(invalid(
            "reconciliation",
            "expected unique IDs and positive bounded minor-unit amounts",
        ));
    }
    Ok(lines)
}

fn candidates(invoices: &[Line], payments: &[Line], tolerance: u32) -> Result<Vec<Group>> {
    let mut groups = Vec::new();
    let mut pay = subsets(payments);
    pay.sort_unstable_by_key(|&(mask, total)| (total, mask));
    let tolerance = u64::from(tolerance);
    for (invoice_mask, invoice) in subsets(invoices).into_iter().skip(1) {
        let start = pay.partition_point(|&(_, total)| total < invoice.saturating_sub(tolerance));
        for &(payment_mask, payment) in pay
            .iter()
            .skip(start)
            .take_while(|(_, total)| *total <= invoice.saturating_add(tolerance))
        {
            if payment_mask == 0 {
                continue;
            }
            if groups.len() >= MAX_CANDIDATES {
                return Err(WorkerError::Limit("reconciliation candidates"));
            }
            groups.push(Group {
                mask: invoice_mask | (payment_mask << invoices.len()),
                invoice,
                payment,
            });
        }
    }
    Ok(groups)
}

fn subsets(lines: &[Line]) -> Vec<(u32, u64)> {
    let cap = 1_usize
        .checked_shl(u32::try_from(lines.len()).unwrap_or(0))
        .unwrap_or(1);
    let mut sums = Vec::with_capacity(cap);
    sums.push((0_u32, 0_u64));
    for (index, line) in lines.iter().enumerate() {
        let total = u64::from(line.amount);
        let b = bit(index);
        let len = sums.len();
        for pos in 0..len {
            if let Some(&(mask, value)) = sums.get(pos) {
                sums.push((mask | b, value.saturating_add(total)));
            }
        }
    }
    sums
}

fn bit(index: usize) -> u32 {
    1_u32
        .checked_shl(u32::try_from(index).unwrap_or(u32::MAX))
        .unwrap_or_default()
}

fn selected(lines: &[Line], mask: u32) -> impl Iterator<Item = &Line> {
    lines
        .iter()
        .enumerate()
        .filter_map(move |(index, line)| (mask & bit(index) != 0).then_some(line))
}

fn model(groups: &[Group], count: usize) -> Result<(Problem, Vec<microlp::Variable>)> {
    let mut model = Problem::new(OptimizationDirection::Maximize);
    let vars: Vec<_> = groups
        .iter()
        .map(|group| {
            let volume = group.invoice.min(group.payment);
            let low = u32::try_from(volume & u64::from(u32::MAX)).or_invalid("MILP objective")?;
            let high = u32::try_from(volume >> 32).or_invalid("MILP objective")?;
            Ok(model.add_binary_var(f64::from(high).mul_add(4_294_967_296.0, f64::from(low))))
        })
        .collect::<Result<_>>()?;
    for line in 0..count {
        model.add_constraint(
            groups
                .iter()
                .zip(&vars)
                .filter_map(|(group, &var)| (group.mask & bit(line) != 0).then_some((var, 1.0))),
            ComparisonOp::Le,
            1.0,
        );
    }
    Ok((model, vars))
}

fn optimum(model: &Problem) -> Result<Option<microlp::Solution>> {
    let mut options = SolveOptions::default();
    options.node_limit = Some(4096);
    match model.solve_with(options).or_invalid("MILP")? {
        SolveOutcome::Solution(solution) if solution.status() == SolutionStatus::Optimal => {
            Ok(Some(solution))
        }
        SolveOutcome::Solution(_) | SolveOutcome::Interrupted(_) => Ok(None),
    }
}

/// For each mask, all solutions either skip its first line or take exactly one
/// eligible group containing that line. This supplies an integer upper bound
/// and a reproducible tie-break independent of simplex rounding and pivots.
fn certify(
    remaining: u32,
    groups: &[Group],
    by_line: &[Vec<usize>],
    cache: &mut BTreeMap<u32, (Score, Option<usize>)>,
) -> Score {
    if remaining == 0 {
        return Score::default();
    }
    if let Some((score, _)) = cache.get(&remaining) {
        return *score;
    }
    let mut best = (
        certify(
            remaining & remaining.saturating_sub(1),
            groups,
            by_line,
            cache,
        ),
        None,
    );
    let first = usize::try_from(remaining.trailing_zeros()).unwrap_or(usize::MAX);
    for &index in by_line.get(first).into_iter().flatten() {
        let Some(&group) = groups.get(index) else {
            continue;
        };
        if group.mask & remaining == group.mask {
            let score = certify(remaining & !group.mask, groups, by_line, cache).include(group);
            if score > best.0 {
                best = (score, Some(index));
            }
        }
    }
    cache.insert(remaining, best);
    best.0
}

fn fingerprint<T: Serialize>(input: &T) -> Result<EvidenceProvenance> {
    let bytes = canonical_json("reconciliation input", input)?;
    Ok(EvidenceProvenance::of(&bytes))
}
