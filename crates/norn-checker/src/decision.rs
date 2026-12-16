use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::decision::{CapacityGoal, Recourse};
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AggFn, SortDirection, ViewIrV2, ViewValue};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Blocker {
    AnticipatoryPlan,
    InvalidGoal,
    PopulationMismatch,
    InvalidGrain,
    IncompleteHistory,
    AmbiguousPeriod,
    InvalidObservation,
    UnqualifiedForecast,
    NoFeasiblePlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Alternative {
    pub index: u16,
    pub cost: u64,
    pub changes: u64,
    pub uncovered: u64,
    pub worst_shortfall: u64,
    pub covered_paths: u32,
}

impl Alternative {
    fn dominates(&self, other: &Self) -> bool {
        let a = [
            self.cost,
            self.changes,
            self.uncovered,
            self.worst_shortfall,
        ];
        let b = [
            other.cost,
            other.changes,
            other.uncovered,
            other.worst_shortfall,
        ];
        self.covered_paths >= other.covered_paths
            && a.iter().zip(b).all(|(x, y)| *x <= y)
            && (a != b || self.covered_paths > other.covered_paths)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Validation {
    pub predictions: u32,
    pub absolute_error: u64,
    pub seasonal_naive_error: u64,
    pub inside_p10_p90: u32,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Forecast {
    pub by_step: Vec<Validation>,
    pub evidence_digest: String,
    pub through: i32,
    pub paths: Vec<Vec<u32>>,
    pub p10: Vec<u32>,
    pub p50: Vec<u32>,
    pub p90: Vec<u32>,
    pub validation: Validation,
    pub frontier: Vec<Alternative>,
    pub feasible: u16,
    pub blocker: Option<Blocker>,
}

fn bands(values: &[u32]) -> [u32; 3] {
    [1, 5, 9].map(|q| values[(q * values.len()).div_ceil(10) - 1])
}

fn validate(goal: &CapacityGoal, view: &ViewIrV2) -> Result<(), Blocker> {
    let n = usize::from(goal.horizon);
    if !(1..=64).contains(&n)
        || !(5..=64).contains(&goal.history_blocks)
        || goal.capacity_per_unit == 0
        || goal.min_coverage_bps > 10000
        || goal.through.checked_add(i32::from(goal.horizon)).is_none()
        || goal.current.len() != n
        || goal.committed.len() != n
        || !(1..=256).contains(&goal.alternatives.len())
        || goal.alternatives.iter().any(|a| a.len() != n)
        || (!goal.recourse.is_empty() && goal.recourse.len() != goal.alternatives.len())
        || (goal.advance
            && (goal.committed.iter().any(Option::is_some)
                || !view.order_by.first().is_some_and(|o| {
                    o.column == goal.period && o.direction == SortDirection::Desc
                })))
    {
        return Err(Blocker::InvalidGoal);
    }
    let mut unique = BTreeSet::new();
    for (index, base) in goal.alternatives.iter().enumerate() {
        let branch = goal.recourse.get(index).and_then(Option::as_ref);
        if let Some(Recourse { after, units, .. }) = branch {
            let at = usize::from(*after);
            if at == 0 || at >= n || units.len() != n || units[..at] != base[..at] {
                return Err(Blocker::AnticipatoryPlan);
            }
        }
        if !unique.insert((base, branch.map(|b| (b.after, b.at_least, &b.units)))) {
            return Err(Blocker::InvalidGoal);
        }
    }
    if view.from.0 != goal.population
        || !view.select.iter().any(|c| {
            c.name == goal.count
                && matches!(
                    c.value,
                    ViewValue::Aggregate {
                        fun: AggFn::Count,
                        path: None
                    }
                )
        })
    {
        return Err(Blocker::PopulationMismatch);
    }
    if goal.period == goal.count || view.group_by.len() != 1 || view.select.len() != 2
        || !view.select.iter().any(|c| c.name == goal.period && matches!(c.ty, CoreType::Int(_))
            && matches!(&c.value, ViewValue::Field {path} if path.hops.is_empty() && path.property == view.group_by[0])) {
        return Err(Blocker::InvalidGrain);
    }
    Ok(())
}

fn commitment(goal: &CapacityGoal, units: &[u16]) -> Option<(u64, u64)> {
    if units
        .iter()
        .zip(&goal.committed)
        .any(|(&u, lock)| lock.is_some_and(|x| x != u))
    {
        return None;
    }
    let changes = units
        .iter()
        .zip(&goal.current)
        .map(|(&a, &b)| u64::from(a.abs_diff(b)))
        .sum::<u64>();
    let cost = units.iter().copied().map(u64::from).sum::<u64>() * u64::from(goal.unit_cost)
        + changes * u64::from(goal.change_cost);
    (cost <= u64::from(goal.max_cost)).then_some((cost, changes))
}

#[derive(Default)]
pub struct DecisionCache {
    goal: Option<CapacityGoal>,
    scores: BTreeMap<Vec<u32>, Vec<u64>>,
}

fn shortfalls(goal: &CapacityGoal, path: &[u32]) -> Vec<u64> {
    goal.alternatives
        .iter()
        .enumerate()
        .map(|(index, units)| {
            let rule = goal.recourse.get(index).and_then(Option::as_ref);
            let applied = rule
                .filter(|r| path[usize::from(r.after) - 1] >= r.at_least)
                .map_or(units.as_slice(), |r| r.units.as_slice());
            path.iter()
                .zip(applied)
                .map(|(&d, &u)| {
                    u64::from(d).saturating_sub(u64::from(u) * u64::from(goal.capacity_per_unit))
                })
                .sum()
        })
        .collect()
}

fn score(
    goal: &CapacityGoal,
    paths: &[&[u64]],
    index: usize,
    units: &[u16],
) -> Option<Alternative> {
    let (mut cost, mut changes) = commitment(goal, units)?;
    let rule = goal.recourse.get(index).and_then(Option::as_ref);
    if let Some(branch) = rule {
        let (c, d) = commitment(goal, &branch.units)?;
        cost = cost.max(c);
        changes = changes.max(d);
    }
    let mut result = Alternative {
        index: u16::try_from(index).ok()?,
        cost,
        changes,
        uncovered: 0,
        worst_shortfall: 0,
        covered_paths: 0,
    };
    for path in paths {
        let shortfall = path[index];
        result.uncovered += shortfall;
        result.worst_shortfall = result.worst_shortfall.max(shortfall);
        if shortfall == 0 {
            result.covered_paths += 1;
        }
    }
    (result.covered_paths * 10000
        >= u32::from(goal.history_blocks) * u32::from(goal.min_coverage_bps))
    .then_some(result)
}

pub fn evaluate(
    goal: &CapacityGoal,
    view: &ViewIrV2,
    rows: &[Map<String, Value>],
) -> Result<Forecast, Blocker> {
    DecisionCache::default().evaluate(goal, view, rows)
}

impl DecisionCache {
    pub fn evaluate(
        &mut self,
        goal: &CapacityGoal,
        view: &ViewIrV2,
        rows: &[Map<String, Value>],
    ) -> Result<Forecast, Blocker> {
        validate(goal, view)?;
        let n = usize::from(goal.horizon);
        let blocks = usize::from(goal.history_blocks);
        let through = if goal.advance {
            let last = rows
                .first()
                .and_then(|row| row.get(&goal.period))
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .ok_or(Blocker::IncompleteHistory)?;
            if last < goal.through || last.checked_add(i32::from(goal.horizon)).is_none() {
                return Err(Blocker::IncompleteHistory);
            }
            last
        } else {
            goal.through
        };
        let start = through
            .checked_sub(i32::from(goal.horizon) * i32::from(goal.history_blocks) - 1)
            .ok_or(Blocker::InvalidGoal)?;
        let mut observations = BTreeMap::new();
        for row in rows {
            let period = row
                .get(&goal.period)
                .and_then(Value::as_i64)
                .and_then(|i| i32::try_from(i).ok())
                .ok_or(Blocker::InvalidObservation)?;
            if !(start..=through).contains(&period) {
                continue;
            }
            let count = row
                .get(&goal.count)
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or(Blocker::InvalidObservation)?;
            if observations.insert(period, count).is_some() {
                return Err(Blocker::AmbiguousPeriod);
            }
        }
        if observations.len() != blocks * n {
            return Err(Blocker::IncompleteHistory);
        }
        let series = observations.into_values().collect::<Vec<_>>();
        let paths = series
            .chunks_exact(n)
            .map(<[u32]>::to_vec)
            .collect::<Vec<_>>();
        let evidence = serde_json::to_vec(&("seasonal-block-v1", goal, view, through, &paths))
            .map_err(|_| Blocker::InvalidGoal)?;
        let mut by_step = vec![Validation::default(); n];
        let mut columns = vec![Vec::with_capacity(blocks); n];
        for (origin, path) in paths.iter().enumerate() {
            for (step, (&actual, column)) in path.iter().zip(&mut columns).enumerate() {
                if origin >= 3 {
                    let [lo, mid, hi] = bands(column);
                    let validation = &mut by_step[step];
                    validation.predictions += 1;
                    validation.absolute_error += u64::from(mid.abs_diff(actual));
                    validation.seasonal_naive_error +=
                        u64::from(paths[origin - 1][step].abs_diff(actual));
                    if (lo..=hi).contains(&actual) {
                        validation.inside_p10_p90 += 1;
                    }
                }
                column.insert(column.partition_point(|v| *v < actual), actual);
            }
        }
        let mut validation = Validation::default();
        for step in &by_step {
            validation.predictions += step.predictions;
            validation.absolute_error += step.absolute_error;
            validation.seasonal_naive_error += step.seasonal_naive_error;
            validation.inside_p10_p90 += step.inside_p10_p90;
        }
        let mut result = Forecast {
            by_step,
            evidence_digest: format!("{:x}", Sha256::digest(evidence)),
            through,
            paths,
            p10: vec![],
            p50: vec![],
            p90: vec![],
            validation,
            frontier: vec![],
            feasible: 0,
            blocker: None,
        };
        for column in columns {
            let [lo, mid, hi] = bands(&column);
            result.p10.push(lo);
            result.p50.push(mid);
            result.p90.push(hi);
        }
        if result.by_step.iter().any(|score| {
            score.absolute_error > u64::from(goal.max_mae) * u64::from(score.predictions)
                || score.absolute_error > score.seasonal_naive_error
        }) {
            result.blocker = Some(Blocker::UnqualifiedForecast);
            return Ok(result);
        }
        if self.goal.as_ref() != Some(goal) {
            self.scores.clear();
            self.goal = Some(goal.clone());
        }
        let active = result
            .paths
            .iter()
            .map(Vec::as_slice)
            .collect::<BTreeSet<_>>();
        self.scores
            .retain(|path, _| active.contains(path.as_slice()));
        for path in active {
            if !self.scores.contains_key(path) {
                self.scores.insert(path.to_vec(), shortfalls(goal, path));
            }
        }
        let scores = result
            .paths
            .iter()
            .map(|p| {
                self.scores
                    .get(p)
                    .map(Vec::as_slice)
                    .ok_or(Blocker::InvalidObservation)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let feasible = goal
            .alternatives
            .iter()
            .enumerate()
            .filter_map(|(i, a)| score(goal, &scores, i, a))
            .collect::<Vec<_>>();
        result.feasible = u16::try_from(feasible.len()).map_err(|_| Blocker::InvalidGoal)?;
        result.frontier = feasible
            .iter()
            .filter(|a| !feasible.iter().any(|b| b.dominates(a)))
            .cloned()
            .collect();
        if result.feasible == 0 {
            result.blocker = Some(Blocker::NoFeasiblePlan);
        }
        Ok(result)
    }
}
