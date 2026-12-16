#![doc = " Usefulness over atom matrices (Maranget's algorithm with atom classes as"]
#![doc = " constructors), and the exhaustiveness, reachability and overlap analyses"]
#![doc = " built on it."]

use std::collections::BTreeMap;

use norn_ir::v2::idx::ArmId;
use norn_ir::v2::matching::{Exhaustiveness, HitPolicyV3, MatchReport, MatchTable};

use crate::MatchError;
use crate::domain::{AtomSet, Matrix, arm_id};

#[doc = " The most missing rows one report lists."]
pub const MAX_MISSING_ROWS: usize = 16;

#[doc = " The analysis step budget ran out."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Exhausted;

#[doc = " Remaining analysis steps."]
#[derive(Debug)]
pub(crate) struct Budget(u64);

impl Budget {
    pub(crate) fn new(steps: u64) -> Self {
        Self(steps)
    }

    pub(crate) fn charge(&mut self, cost: usize) -> Result<(), Exhausted> {
        let cost = u64::try_from(cost).unwrap_or(u64::MAX).max(1);
        self.0 = self.0.checked_sub(cost).ok_or(Exhausted)?;
        Ok(())
    }
}

#[doc = " The atoms of `context` grouped by which of `sets` contain them, ordered by"]
#[doc = " their least atom. Every set holds each class whole or not at all."]
#[doc = ""]
#[doc = " Uses bit-packed `u64` signatures (zero heap allocation per atom for ≤ 64"]
#[doc = " sets, and 8× denser `Vec<u64>` words above 64 sets)."]
pub(crate) fn classes(
    context: &AtomSet,
    sets: &[&AtomSet],
    budget: &mut Budget,
) -> Result<Vec<AtomSet>, Exhausted> {
    if sets.len() <= 64 {
        let mut groups: BTreeMap<u64, Vec<u32>> = BTreeMap::new();
        for atom in context.atoms() {
            budget.charge(sets.len())?;
            let mut signature = 0_u64;
            for (bit, set) in sets.iter().enumerate() {
                if set.holds(atom)
                    && let Ok(shift) = u32::try_from(bit)
                {
                    signature |= 1_u64.checked_shl(shift).unwrap_or(0);
                }
            }
            groups.entry(signature).or_default().push(atom);
        }
        let mut out: Vec<AtomSet> = groups.into_values().map(AtomSet::from_atoms).collect();
        out.sort();
        return Ok(out);
    }

    let words = sets.len().saturating_add(63).checked_div(64).unwrap_or(1);
    let mut groups: BTreeMap<Vec<u64>, Vec<u32>> = BTreeMap::new();
    for atom in context.atoms() {
        budget.charge(sets.len())?;
        let mut signature = vec![0_u64; words];
        for (bit, set) in sets.iter().enumerate() {
            if set.holds(atom) {
                let word = bit.checked_div(64).unwrap_or(0);
                let offset = u32::try_from(bit.checked_rem(64).unwrap_or(0)).unwrap_or(0);
                if let Some(slot) = signature.get_mut(word) {
                    *slot |= 1_u64.checked_shl(offset).unwrap_or(0);
                }
            }
        }
        groups.entry(signature).or_default().push(atom);
    }
    let mut out: Vec<AtomSet> = groups.into_values().map(AtomSet::from_atoms).collect();
    out.sort();
    Ok(out)
}

#[doc = " Up to `limit` atom vectors, one atom per column of `query`, that lie in"]
#[doc = " `query` and in no row of `rows`."]
pub(crate) fn uncovered(
    rows: &[&[AtomSet]],
    query: &[AtomSet],
    limit: usize,
    budget: &mut Budget,
) -> Result<Vec<Vec<u32>>, Exhausted> {
    let mut out = Vec::new();
    walk(rows, query, limit, budget, &mut Vec::new(), &mut out)?;
    Ok(out)
}

fn walk(
    rows: &[&[AtomSet]],
    query: &[AtomSet],
    limit: usize,
    budget: &mut Budget,
    prefix: &mut Vec<u32>,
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
        let mut row = prefix.clone();
        for set in query {
            let Some(atom) = set.first() else {
                return Ok(());
            };
            row.push(atom);
        }
        out.push(row);
        return Ok(());
    }
    let heads: Vec<&AtomSet> = rows.iter().filter_map(|row| row.first()).collect();
    for class in classes(head, &heads, budget)? {
        let Some(atom) = class.first() else {
            continue;
        };
        let rest: Vec<&[AtomSet]> = rows
            .iter()
            .filter_map(|row| {
                let (first, rest) = row.split_first()?;
                first.holds(atom).then_some(rest)
            })
            .collect();
        prefix.push(atom);
        walk(&rest, tail, limit, budget, prefix, out)?;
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
    for (at, row) in matrix.rows.iter().enumerate() {
        let below = match policy {
            HitPolicyV3::Collect => 0,
            HitPolicyV3::First | HitPolicyV3::Unique => at,
        };
        if uncovered(&unguarded(matrix, below), row, 1, budget)?.is_empty() {
            out.push(arm_id(at));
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

#[doc = " Whether the table's unguarded arms cover every scrutinee value, with up to"]
#[doc = " [`MAX_MISSING_ROWS`] concrete rows they miss."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`MatchError::TooLarge`] when the analysis needs more than `budget` steps,"]
#[doc = " or the [`MatchError`] that makes the table ill-typed."]
pub fn check_exhaustiveness(table: &MatchTable, budget: u64) -> Result<Exhaustiveness, MatchError> {
    run(table, budget, missing)
}

#[doc = " Arms no value selects: under `first` and `unique`, arms the earlier"]
#[doc = " unguarded arms cover; under `collect`, arms that match no value."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`check_exhaustiveness`]."]
pub fn find_unreachable(table: &MatchTable, budget: u64) -> Result<Vec<ArmId>, MatchError> {
    run(table, budget, |matrix, steps| {
        unreachable(matrix, table.hit_policy, steps)
    })
}

#[doc = " Every pair of arms, in source order, that match at least one common value."]
#[doc = " Guards are ignored: a guarded arm may hold."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`check_exhaustiveness`]."]
pub fn find_overlaps(table: &MatchTable, budget: u64) -> Result<Vec<[ArmId; 2]>, MatchError> {
    run(table, budget, overlaps)
}

#[doc = " The coverage report of `table`, with every analysis under one shared"]
#[doc = " `budget` of steps."]
#[doc = ""]
#[doc = " Overlaps are reported for the `unique` hit policy only. When the budget"]
#[doc = " runs out the report is [`Exhaustiveness::TooLarge`] with no arm lists: it"]
#[doc = " then proves nothing about reachability or overlaps."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The [`MatchError`] that makes the table ill-typed."]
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
