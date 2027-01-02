use norn_ir::v2::idx::ArmId;
use norn_ir::v2::matching::{Exhaustiveness, HitPolicyV3, MatchReport, MatchTable};

use crate::MatchError;
use crate::domain::{AtomSet, Matrix, SplitResult, arm_id};

pub const MAX_MISSING_ROWS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Exhausted;

#[derive(Debug)]
pub(crate) struct Budget(u64);

impl Budget {
    pub(crate) fn new(steps: u64) -> Self {
        Self(steps)
    }

    #[inline]
    pub(crate) fn charge(&mut self, cost: usize) -> Result<(), Exhausted> {
        let cost = u64::try_from(cost).unwrap_or(u64::MAX).max(1);
        self.0 = self.0.checked_sub(cost).ok_or(Exhausted)?;
        Ok(())
    }

    #[inline]
    pub(crate) fn charge_raw(&mut self, cost: u64) -> Result<(), Exhausted> {
        if cost == 0 {
            return Ok(());
        }
        self.0 = self.0.checked_sub(cost).ok_or(Exhausted)?;
        Ok(())
    }

    #[inline]
    pub(crate) fn charge_many(&mut self, times: u64, cost: usize) -> Result<(), Exhausted> {
        if times == 0 {
            return Ok(());
        }
        let step = u64::try_from(cost).unwrap_or(u64::MAX).max(1);
        let total = times.checked_mul(step).ok_or(Exhausted)?;
        self.0 = self.0.checked_sub(total).ok_or(Exhausted)?;
        Ok(())
    }
}

pub(crate) fn classes(
    context: &AtomSet,
    sets: &[&AtomSet],
    budget: &mut Budget,
) -> Result<Vec<AtomSet>, Exhausted> {
    budget.charge_many(context.atom_count(), sets.len())?;
    let (Some(ctx_lo), Some(ctx_hi)) = (context.first(), context.last()) else {
        return Ok(Vec::new());
    };
    if context.is_singleton() {
        return Ok(vec![context.clone()]);
    }
    let mut parts: Vec<AtomSet> = Vec::with_capacity(8);
    parts.push(context.clone());
    let mut done = 0_usize;
    let mut prev: Option<&AtomSet> = None;
    for &set in sets {
        if done >= parts.len() {
            break;
        }
        if prev == Some(set) {
            continue;
        }
        prev = Some(set);
        let (Some(s_lo), Some(s_hi)) = (set.first(), set.last()) else {
            continue;
        };
        if s_hi < ctx_lo || ctx_hi < s_lo {
            continue;
        }
        if set.range_count() == 1 && s_lo <= ctx_lo && ctx_hi <= s_hi {
            continue;
        }
        let end = parts.len();
        let mut i = done;
        while i < end {
            let split = match parts.get(i) {
                Some(part) => part.split_by(set),
                None => break,
            };
            match split {
                SplitResult::Disjoint | SplitResult::Subset => {}
                SplitResult::Both(inside, outside) => {
                    let inside_single = inside.is_singleton();
                    if let Some(slot) = parts.get_mut(i) {
                        *slot = inside;
                    }
                    if inside_single {
                        parts.swap(i, done);
                        done = done.saturating_add(1);
                    }
                    parts.push(outside);
                }
            }
            i = i.saturating_add(1);
        }
        let new_end = parts.len();
        let mut k = end;
        while k < new_end {
            if parts.get(k).is_some_and(AtomSet::is_singleton) {
                parts.swap(k, done);
                done = done.saturating_add(1);
            }
            k = k.saturating_add(1);
        }
    }
    parts.sort_unstable_by_key(AtomSet::first);
    Ok(parts)
}

pub(crate) fn uncovered(
    rows: &[&[AtomSet]],
    query: &[AtomSet],
    limit: usize,
    budget: &mut Budget,
) -> Result<Vec<Vec<u32>>, Exhausted> {
    let mut out = Vec::new();
    let mut prefix = Vec::with_capacity(query.len());
    let mut heads = Vec::with_capacity(rows.len());
    walk(
        rows,
        query,
        limit,
        budget,
        &mut prefix,
        &mut heads,
        &mut out,
    )?;
    Ok(out)
}

fn walk<'a>(
    rows: &[&'a [AtomSet]],
    query: &[AtomSet],
    limit: usize,
    budget: &mut Budget,
    prefix: &mut Vec<u32>,
    heads: &mut Vec<&'a AtomSet>,
    out: &mut Vec<Vec<u32>>,
) -> Result<(), Exhausted> {
    if out.len() >= limit {
        return Ok(());
    }
    budget.charge(rows.len())?;
    let Some((head, tail)) = query.split_first() else {
        if rows.is_empty() {
            out.push(prefix.clone());
        }
        return Ok(());
    };
    if rows.is_empty() {
        let mut row = Vec::with_capacity(prefix.len().saturating_add(query.len()));
        row.extend_from_slice(prefix);
        for set in query {
            let Some(atom) = set.first() else {
                return Ok(());
            };
            row.push(atom);
        }
        out.push(row);
        return Ok(());
    }
    heads.clear();
    heads.extend(rows.iter().filter_map(|row| row.first()));
    let split = classes(head, heads, budget)?;
    let mut rest: Vec<&'a [AtomSet]> = Vec::with_capacity(rows.len());
    for class in split {
        let Some(atom) = class.first() else {
            continue;
        };
        rest.clear();
        for row in rows {
            if let Some((first, tail_row)) = row.split_first()
                && first.holds(atom)
            {
                rest.push(tail_row);
            }
        }
        prefix.push(atom);
        walk(&rest, tail, limit, budget, prefix, heads, out)?;
        prefix.pop();
        if out.len() >= limit {
            break;
        }
    }
    Ok(())
}

fn unguarded(matrix: &Matrix, below: usize) -> Vec<&[AtomSet]> {
    matrix
        .rows
        .iter()
        .zip(&matrix.guarded)
        .take(below)
        .filter(|(_, guarded)| !**guarded)
        .map(|(row, _)| row.as_slice())
        .collect()
}

pub(crate) fn missing(matrix: &Matrix, budget: &mut Budget) -> Result<Exhaustiveness, Exhausted> {
    let rows = unguarded(matrix, matrix.rows.len());
    let found = uncovered(&rows, &matrix.full(), MAX_MISSING_ROWS, budget)?;
    Ok(if found.is_empty() {
        Exhaustiveness::Exhaustive
    } else {
        Exhaustiveness::Missing {
            rows: found.iter().map(|atoms| matrix.witness(atoms)).collect(),
        }
    })
}

pub(crate) fn unreachable(
    matrix: &Matrix,
    policy: HitPolicyV3,
    budget: &mut Budget,
) -> Result<Vec<ArmId>, Exhausted> {
    let mut out = Vec::new();
    match policy {
        HitPolicyV3::Collect => {
            for (at, row) in matrix.rows.iter().enumerate() {
                if uncovered(&[], row, 1, budget)?.is_empty() {
                    out.push(arm_id(at));
                }
            }
        }
        HitPolicyV3::First | HitPolicyV3::Unique => {
            let mut prior: Vec<&[AtomSet]> = Vec::with_capacity(matrix.rows.len());
            for (at, row) in matrix.rows.iter().enumerate() {
                if uncovered(&prior, row, 1, budget)?.is_empty() {
                    out.push(arm_id(at));
                }
                if !matrix.guarded.get(at).copied().unwrap_or(false) {
                    prior.push(row.as_slice());
                }
            }
        }
    }
    Ok(out)
}

pub(crate) fn overlaps(matrix: &Matrix, budget: &mut Budget) -> Result<Vec<[ArmId; 2]>, Exhausted> {
    let mut out = Vec::new();
    for (at, row) in matrix.rows.iter().enumerate() {
        for (later, other) in matrix.rows.iter().enumerate().skip(at.saturating_add(1)) {
            if row.is_empty() {
                budget.charge(1)?;
            }
            let mut overlap = true;
            for (mine, theirs) in row.iter().zip(other) {
                budget.charge(
                    mine.range_count()
                        .saturating_add(theirs.range_count())
                        .max(1),
                )?;
                if !mine.intersects(theirs) {
                    overlap = false;
                    break;
                }
            }
            if overlap {
                out.push([arm_id(at), arm_id(later)]);
            }
        }
    }
    Ok(out)
}

fn run<T>(
    table: &MatchTable,
    budget: u64,
    analysis: impl FnOnce(&Matrix, &mut Budget) -> Result<T, Exhausted>,
) -> Result<T, MatchError> {
    let matrix = Matrix::new(table)?;
    analysis(&matrix, &mut Budget(budget))
        .map_err(|Exhausted| MatchError::TooLarge { bound: budget })
}

pub fn check_exhaustiveness(table: &MatchTable, budget: u64) -> Result<Exhaustiveness, MatchError> {
    run(table, budget, missing)
}

pub fn find_unreachable(table: &MatchTable, budget: u64) -> Result<Vec<ArmId>, MatchError> {
    run(table, budget, |matrix, steps| {
        unreachable(matrix, table.hit_policy, steps)
    })
}

pub fn find_overlaps(table: &MatchTable, budget: u64) -> Result<Vec<[ArmId; 2]>, MatchError> {
    run(table, budget, overlaps)
}

pub fn analyze_match(table: &MatchTable, budget: u64) -> Result<MatchReport, MatchError> {
    let matrix = Matrix::new(table)?;
    Ok(
        report(&matrix, table.hit_policy, &mut Budget(budget)).unwrap_or_else(|Exhausted| {
            MatchReport {
                exhaustiveness: Exhaustiveness::TooLarge { bound: budget },
                unreachable: Vec::new(),
                overlaps: Vec::new(),
            }
        }),
    )
}

fn report(
    matrix: &Matrix,
    policy: HitPolicyV3,
    budget: &mut Budget,
) -> Result<MatchReport, Exhausted> {
    let exhaustiveness = missing(matrix, budget)?;
    let dead = unreachable(matrix, policy, budget)?;
    let pairs = match policy {
        HitPolicyV3::Unique => overlaps(matrix, budget)?,
        HitPolicyV3::First | HitPolicyV3::Collect => Vec::new(),
    };
    Ok(MatchReport {
        exhaustiveness,
        unreachable: dead,
        overlaps: pairs,
    })
}
