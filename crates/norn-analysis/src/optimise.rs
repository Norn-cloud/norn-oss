use std::collections::BTreeMap;

use norn_ir::v2::analysis::{
    Aim, Amount, AnalysisBlocker, Chosen, ConflictStatus, Direction, Limit, LimitUse, OptimiseGoal,
    OptimiseResult, PlanOption, Relaxation, Scope, Sense, Standing, Term,
};
use norn_ir::v2::view::ViewIrV2;

use crate::Row;
use crate::exact::{Exact, literal};
use crate::search::{AtMost, Model, activity};
use crate::table::{Column, Table};

const MAX_ROWS: usize = 256;
const MAX_LIMITS: usize = 32;
const MAX_LIMIT_ROWS: usize = 1024;
const MAX_CHOICE: i64 = 1_000_000_000;
const MAX_STEPS: u32 = 20_000;

type Blocked<T> = Result<T, AnalysisBlocker>;

struct Linear {
    terms: Vec<(usize, i64)>,
    scale: u8,
}

struct Rule {
    limit: usize,
    group: Option<String>,
    terms: Vec<(usize, i64)>,
    amount: i64,
    scale: u8,
    sense: Sense,
}

struct Plan<'a> {
    goal: &'a OptimiseGoal,
    keys: Vec<String>,
    lower: Vec<i64>,
    upper: Vec<i64>,
    current: Option<Vec<i64>>,
    changes: bool,
    rules: Vec<Rule>,
}

enum Factor {
    Each(Column),
    Same(Exact),
}

impl Factor {
    fn read(table: &Table<'_>, amount: &Amount) -> Blocked<Self> {
        match amount {
            Amount::Column { column } => table.numbers(column).map(Self::Each),
            Amount::Value { value } => Exact::parse(value.as_str())
                .map(Self::Same)
                .ok_or(AnalysisBlocker::InvalidGoal),
        }
    }

    const fn scale(&self) -> u8 {
        match self {
            Self::Each(column) => column.scale,
            Self::Same(value) => value.scale,
        }
    }

    fn at(&self, row: usize, scale: u8) -> Blocked<i128> {
        match self {
            Self::Each(column) => column.values.get(row).and_then(|&mantissa| {
                Exact {
                    mantissa,
                    scale: column.scale,
                }
                .at(scale)
            }),
            Self::Same(value) => value.at(scale),
        }
        .ok_or(AnalysisBlocker::TooLarge)
    }
}

fn narrow(value: i128) -> Blocked<i64> {
    i64::try_from(value).map_err(|_error| AnalysisBlocker::TooLarge)
}

fn columns(terms: &[Term]) -> Vec<&str> {
    terms
        .iter()
        .filter_map(|term| match term {
            Term::Choice {
                per_unit: Amount::Column { column },
            } => Some(column.as_str()),
            Term::Choice {
                per_unit: Amount::Value { .. },
            }
            | Term::Change { .. } => None,
        })
        .collect()
}

fn factors(table: &Table<'_>, terms: &[Term]) -> Blocked<Vec<(bool, Factor)>> {
    if terms.is_empty() {
        return Err(AnalysisBlocker::InvalidGoal);
    }
    terms
        .iter()
        .map(|term| match term {
            Term::Choice { per_unit } => Factor::read(table, per_unit).map(|f| (false, f)),
            Term::Change { per_unit } => {
                let value = Exact::parse(per_unit.as_str())
                    .filter(|value| value.mantissa >= 0)
                    .ok_or(AnalysisBlocker::InvalidGoal)?;
                Ok((true, Factor::Same(value)))
            }
        })
        .collect()
}

fn lower_terms(
    factors: &[(bool, Factor)],
    rows: &[usize],
    width: usize,
    scale: u8,
) -> Blocked<Vec<(usize, i64)>> {
    let mut sums = BTreeMap::<usize, i128>::new();
    for (change, factor) in factors {
        for &row in rows {
            let index = if *change {
                row.checked_add(width).ok_or(AnalysisBlocker::TooLarge)?
            } else {
                row
            };
            let slot = sums.entry(index).or_default();
            *slot = slot
                .checked_add(factor.at(row, scale)?)
                .ok_or(AnalysisBlocker::TooLarge)?;
        }
    }
    sums.into_iter()
        .filter(|(_, value)| *value != 0)
        .map(|(index, value)| narrow(value).map(|value| (index, value)))
        .collect()
}

fn aim(table: &Table<'_>, goal: &OptimiseGoal, aim: &Aim) -> Blocked<Linear> {
    table.measured(&columns(&aim.terms), goal.currency.as_deref())?;
    let factors = factors(table, &aim.terms)?;
    if aim.direction == Direction::Maximise && factors.iter().any(|(change, _)| *change) {
        return Err(AnalysisBlocker::InvalidGoal);
    }
    let scale = factors.iter().map(|(_, f)| f.scale()).max().unwrap_or(0);
    let rows = (0..table.rows.len()).collect::<Vec<_>>();
    let mut terms = lower_terms(&factors, &rows, table.rows.len(), scale)?;
    if aim.direction == Direction::Maximise {
        for (_, value) in &mut terms {
            *value = value.checked_neg().ok_or(AnalysisBlocker::TooLarge)?;
        }
    }
    Ok(Linear { terms, scale })
}

fn groups(
    table: &Table<'_>,
    keys: &[String],
    scope: &Scope,
) -> Blocked<Vec<(Option<String>, Vec<usize>)>> {
    Ok(match scope {
        Scope::All => vec![(None, (0..keys.len()).collect())],
        Scope::Matching { column, equals } => {
            let values = table.text(column)?;
            let rows = values
                .iter()
                .enumerate()
                .filter(|(_, value)| *value == equals)
                .map(|(row, _)| row)
                .collect();
            vec![(None, rows)]
        }
        Scope::EachRow => keys
            .iter()
            .enumerate()
            .map(|(row, key)| (Some(key.clone()), vec![row]))
            .collect(),
        Scope::EachGroup { column } => {
            let mut members = BTreeMap::<String, Vec<usize>>::new();
            for (row, value) in table.text(column)?.into_iter().enumerate() {
                members.entry(value).or_default().push(row);
            }
            members
                .into_iter()
                .map(|(value, rows)| (Some(value), rows))
                .collect()
        }
    })
}

fn rules(
    table: &Table<'_>,
    goal: &OptimiseGoal,
    keys: &[String],
    (index, limit): (usize, &Limit),
) -> Blocked<Vec<Rule>> {
    let mut names = columns(&limit.terms);
    let whole_table = matches!(limit.scope, Scope::All | Scope::Matching { .. });
    if let Amount::Column { column } = &limit.amount {
        if whole_table {
            return Err(AnalysisBlocker::InvalidGoal);
        }
        if !names.is_empty() {
            names.push(column);
        }
    }
    table.measured(&names, goal.currency.as_deref())?;
    let factors = factors(table, &limit.terms)?;
    if limit.sense != Sense::AtMost && factors.iter().any(|(change, _)| *change) {
        return Err(AnalysisBlocker::InvalidGoal);
    }
    let amount = Factor::read(table, &limit.amount)?;
    let scale = factors
        .iter()
        .map(|(_, factor)| factor.scale())
        .fold(amount.scale(), u8::max);
    groups(table, keys, &limit.scope)?
        .into_iter()
        .map(|(group, rows)| {
            let mut amounts = if whole_table {
                vec![amount.at(0, scale)]
            } else {
                rows.iter().map(|&row| amount.at(row, scale)).collect()
            }
            .into_iter();
            let first = amounts.next().ok_or(AnalysisBlocker::InvalidGoal)??;
            for other in amounts {
                if other? != first {
                    return Err(AnalysisBlocker::InvalidValue);
                }
            }
            Ok(Rule {
                limit: index,
                group,
                terms: lower_terms(&factors, &rows, table.rows.len(), scale)?,
                amount: narrow(first)?,
                scale,
                sense: limit.sense,
            })
        })
        .collect()
}

fn whole_amounts(table: &Table<'_>, amount: &Amount) -> Blocked<Vec<i64>> {
    match amount {
        Amount::Column { column } => table.whole(column),
        Amount::Value { value } => {
            let value = value
                .as_str()
                .parse::<i64>()
                .map_err(|_error| AnalysisBlocker::InvalidGoal)?;
            Ok(vec![value; table.rows.len()])
        }
    }
}

impl Rule {
    fn at_most(&self) -> Blocked<Vec<AtMost>> {
        let straight = AtMost {
            terms: self.terms.clone(),
            bound: self.amount,
        };
        let reversed = || -> Option<AtMost> {
            Some(AtMost {
                terms: self
                    .terms
                    .iter()
                    .map(|&(index, value)| Some((index, value.checked_neg()?)))
                    .collect::<Option<_>>()?,
                bound: self.amount.checked_neg()?,
            })
        };
        Ok(match self.sense {
            Sense::AtMost => vec![straight],
            Sense::AtLeast => vec![reversed().ok_or(AnalysisBlocker::TooLarge)?],
            Sense::Exactly => vec![straight, reversed().ok_or(AnalysisBlocker::TooLarge)?],
        })
    }
}

impl<'a> Plan<'a> {
    fn new(table: &Table<'_>, goal: &'a OptimiseGoal) -> Blocked<Self> {
        let keys = table.text(&goal.key)?;
        let unique = keys.iter().collect::<std::collections::BTreeSet<_>>();
        if unique.len() != keys.len() {
            return Err(AnalysisBlocker::DuplicateKey);
        }
        let mut lower = whole_amounts(table, &goal.choices.min)?;
        let mut upper = whole_amounts(table, &goal.choices.max)?;
        let current = goal
            .choices
            .current
            .as_deref()
            .map(|name| table.whole(name))
            .transpose()?;
        if lower
            .iter()
            .chain(&upper)
            .chain(current.iter().flatten())
            .any(|value| !(-MAX_CHOICE..=MAX_CHOICE).contains(value))
        {
            return Err(AnalysisBlocker::TooLarge);
        }
        if let Some(reach) = goal.choices.max_change {
            let current = current.as_ref().ok_or(AnalysisBlocker::InvalidGoal)?;
            for ((lower, upper), &held) in lower.iter_mut().zip(&mut upper).zip(current) {
                *lower = (*lower).max(held.saturating_sub(i64::from(reach)));
                *upper = (*upper).min(held.saturating_add(i64::from(reach)));
            }
        }
        if let Some(name) = &goal.choices.pinned {
            for ((lower, upper), pin) in lower
                .iter_mut()
                .zip(&mut upper)
                .zip(table.optional_whole(name)?)
            {
                if let Some(pin) = pin {
                    *lower = (*lower).max(pin);
                    *upper = (*upper).min(pin);
                }
            }
        }
        let changes = std::iter::once(&goal.aim.terms)
            .chain(goal.trade_off.iter().map(|aim| &aim.terms))
            .chain(goal.limits.iter().map(|limit| &limit.terms))
            .flatten()
            .any(|term| matches!(term, Term::Change { .. }));
        if changes && current.is_none() {
            return Err(AnalysisBlocker::InvalidGoal);
        }
        let mut compiled = Vec::new();
        for entry in goal.limits.iter().enumerate() {
            compiled.extend(rules(table, goal, &keys, entry)?);
        }
        if compiled.len() > MAX_LIMIT_ROWS {
            return Err(AnalysisBlocker::TooLarge);
        }
        Ok(Self {
            goal,
            keys,
            lower,
            upper,
            current,
            changes,
            rules: compiled,
        })
    }

    fn model(&self, active: impl Fn(usize) -> bool) -> Blocked<Model> {
        let too_large = || AnalysisBlocker::TooLarge;
        let width = self.keys.len();
        let mut model = Model {
            lower: self.lower.clone(),
            upper: self.upper.clone(),
            rows: Vec::new(),
            cost: Vec::new(),
        };
        if let Some(current) = self.current.as_ref().filter(|_| self.changes) {
            for (row, &held) in current.iter().enumerate() {
                let lower = *self.lower.get(row).ok_or_else(too_large)?;
                let upper = *self.upper.get(row).ok_or_else(too_large)?;
                let reach = held
                    .saturating_sub(lower)
                    .max(upper.saturating_sub(held))
                    .max(0);
                let index = width.checked_add(row).ok_or_else(too_large)?;
                model.lower.push(0);
                model.upper.push(reach);
                model.rows.push(AtMost {
                    terms: vec![(row, 1), (index, -1)],
                    bound: held,
                });
                model.rows.push(AtMost {
                    terms: vec![(row, -1), (index, -1)],
                    bound: held.checked_neg().ok_or_else(too_large)?,
                });
            }
        }
        model.cost = vec![0; model.lower.len()];
        for rule in self.rules.iter().filter(|rule| active(rule.limit)) {
            model.rows.extend(rule.at_most()?);
        }
        Ok(model)
    }

    fn settle(&self, mut point: Vec<i64>) -> Option<Vec<i64>> {
        if let Some(current) = self.current.as_ref().filter(|_| self.changes) {
            let width = self.keys.len();
            for (row, &held) in current.iter().enumerate() {
                let change = point.get(row)?.checked_sub(held)?.checked_abs()?;
                *point.get_mut(width.checked_add(row)?)? = change;
            }
        }
        Some(point)
    }

    fn best(
        &self,
        first: &Linear,
        second: Option<&Linear>,
        cap: Option<AtMost>,
        remaining: &mut u32,
    ) -> Blocked<(Option<Vec<i64>>, bool)> {
        let mut model = self.model(|_| true)?;
        model.rows.extend(cap);
        price(&mut model, &first.terms)?;
        let outcome = model.search(remaining);
        let Some(point) = outcome.best.and_then(|point| self.settle(point)) else {
            return Ok((None, outcome.complete));
        };
        let Some(second) = second else {
            return Ok((Some(point), outcome.complete));
        };
        let reached = activity(&first.terms, &point).ok_or(AnalysisBlocker::TooLarge)?;
        model.rows.push(AtMost {
            terms: first.terms.clone(),
            bound: narrow(reached)?,
        });
        price(&mut model, &second.terms)?;
        let refined = model.search(remaining);
        let complete = outcome.complete && refined.complete;
        let point = refined
            .best
            .and_then(|point| self.settle(point))
            .unwrap_or(point);
        Ok((Some(point), complete))
    }

    fn option(
        &self,
        point: &[i64],
        proved: bool,
        aim: &Linear,
        trade_off: Option<&Linear>,
    ) -> Blocked<PlanOption> {
        let shown = |linear: &Linear, aim: &Aim| {
            let value = activity(&linear.terms, point).ok_or(AnalysisBlocker::TooLarge)?;
            let value = if aim.direction == Direction::Maximise {
                value.checked_neg().ok_or(AnalysisBlocker::TooLarge)?
            } else {
                value
            };
            literal(value, linear.scale)
        };
        let choices = self
            .keys
            .iter()
            .zip(point)
            .zip(0_u32..)
            .enumerate()
            .map(|(index, ((key, &value), row))| Chosen {
                key: key.clone(),
                row,
                value,
                change: self
                    .current
                    .as_ref()
                    .and_then(|current| value.checked_sub(*current.get(index)?)),
            })
            .collect();
        let limits = self
            .rules
            .iter()
            .map(|rule| {
                let used = activity(&rule.terms, point).ok_or(AnalysisBlocker::TooLarge)?;
                Ok(LimitUse {
                    limit: self
                        .goal
                        .limits
                        .get(rule.limit)
                        .map(|limit| limit.name.clone())
                        .ok_or(AnalysisBlocker::InvalidGoal)?,
                    group: rule.group.clone(),
                    used: literal(used, rule.scale)?,
                    amount: literal(i128::from(rule.amount), rule.scale)?,
                    tight: used == i128::from(rule.amount),
                })
            })
            .collect::<Blocked<_>>()?;
        Ok(PlanOption {
            index: 0,
            status: if proved {
                Standing::Proved
            } else {
                Standing::Found
            },
            aim: shown(aim, &self.goal.aim)?,
            trade_off: trade_off
                .zip(self.goal.trade_off.as_ref())
                .map(|(linear, aim)| shown(linear, aim))
                .transpose()?,
            choices,
            limits,
        })
    }

    fn explain(&self, remaining: &mut u32) -> Blocked<OptimiseResult> {
        let mut kept = vec![true; self.goal.limits.len()];
        let mut status = ConflictStatus::Proved;
        for limit in 0..kept.len() {
            let without = |index: usize| index != limit && kept.get(index) == Some(&true);
            let outcome = self.model(without)?.search(remaining);
            match (outcome.best, outcome.complete) {
                (None, true) => {
                    if let Some(slot) = kept.get_mut(limit) {
                        *slot = false;
                    }
                }
                (None, false) => status = ConflictStatus::Unknown,
                (Some(_), _) => {}
            }
        }
        let mut result = OptimiseResult {
            conflict_status: Some(status),
            blocker: Some(AnalysisBlocker::NothingFits),
            ..OptimiseResult::default()
        };
        for (index, limit) in self.goal.limits.iter().enumerate() {
            if kept.get(index) != Some(&true) {
                continue;
            }
            result.conflicts.push(limit.name.clone());
            result
                .relax
                .extend(self.relax(index, &limit.name, remaining)?);
        }
        Ok(result)
    }

    fn relax(&self, limit: usize, name: &str, remaining: &mut u32) -> Blocked<Option<Relaxation>> {
        let mut model = self.model(|index| index != limit)?;
        let slack = model.lower.len();
        let mine = self
            .rules
            .iter()
            .filter(|rule| rule.limit == limit)
            .collect::<Vec<_>>();
        let mut reach = 0_i128;
        for rule in &mine {
            for mut row in rule.at_most()? {
                let most = row
                    .terms
                    .iter()
                    .try_fold(0_i128, |sum, &(index, factor)| {
                        let bound = if factor > 0 {
                            model.upper.get(index)
                        } else {
                            model.lower.get(index)
                        }?;
                        sum.checked_add(i128::from(factor).checked_mul(i128::from(*bound))?)
                    })
                    .and_then(|most| most.checked_sub(i128::from(row.bound)))
                    .ok_or(AnalysisBlocker::TooLarge)?;
                reach = reach.max(most);
                row.terms.push((slack, -1));
                model.rows.push(row);
            }
        }
        model.lower.push(0);
        model.upper.push(narrow(reach)?);
        model.cost.push(1);
        let outcome = model.search(remaining);
        let (Some(point), true) = (outcome.best, outcome.complete) else {
            return Ok(None);
        };
        let by = *point.get(slack).ok_or(AnalysisBlocker::TooLarge)?;
        let scale = mine.first().map_or(0, |rule| rule.scale);
        let single = if let [rule] = mine.as_slice() {
            let used = activity(&rule.terms, &point).ok_or(AnalysisBlocker::TooLarge)?;
            let amount = i128::from(rule.amount);
            let moved = if used > amount {
                amount.checked_add(i128::from(by))
            } else {
                amount.checked_sub(i128::from(by))
            };
            let to = moved.ok_or(AnalysisBlocker::TooLarge)?;
            Some((literal(amount, scale)?, literal(to, scale)?))
        } else {
            None
        };
        let (from, to) = single.unzip();
        Ok(Some(Relaxation {
            limit: name.to_owned(),
            by: literal(i128::from(by), scale)?,
            from,
            to,
        }))
    }
}

fn price(model: &mut Model, terms: &[(usize, i64)]) -> Blocked<()> {
    model.cost.fill(0);
    for &(index, value) in terms {
        *model.cost.get_mut(index).ok_or(AnalysisBlocker::TooLarge)? = value;
    }
    Ok(())
}

fn trade_offs(
    plan: &Plan<'_>,
    aim: &Linear,
    other: &Linear,
    first: Vec<i64>,
    proved: bool,
    remaining: &mut u32,
) -> Blocked<Vec<(i128, i128, Vec<i64>, bool)>> {
    let measure = |point: &[i64]| {
        activity(&aim.terms, point)
            .zip(activity(&other.terms, point))
            .ok_or(AnalysisBlocker::TooLarge)
    };
    let (start_aim, start_other) = measure(&first)?;
    let mut found = vec![(start_aim, start_other, first, proved)];
    let (last, last_proved) = plan.best(other, Some(aim), None, remaining)?;
    if let Some(last) = last {
        let (end_aim, end_other) = measure(&last)?;
        found.push((end_aim, end_other, last, last_proved));
        let gap = start_other
            .checked_sub(end_other)
            .ok_or(AnalysisBlocker::TooLarge)?;
        for quarter in 1..=3_i128 {
            if gap <= 1 {
                break;
            }
            let cap = gap
                .checked_mul(quarter)
                .and_then(|part| part.checked_div(4))
                .and_then(|part| end_other.checked_add(part))
                .ok_or(AnalysisBlocker::TooLarge)?;
            let cap = AtMost {
                terms: other.terms.clone(),
                bound: narrow(cap)?,
            };
            let (point, proved) = plan.best(aim, Some(other), Some(cap), remaining)?;
            if let Some(point) = point {
                let (aim, other) = measure(&point)?;
                found.push((aim, other, point, proved));
            }
        }
    }
    found.sort_by(|a, b| (a.0, a.1, !a.3, &a.2).cmp(&(b.0, b.1, !b.3, &b.2)));
    let mut kept: Vec<(i128, i128, Vec<i64>, bool)> = Vec::new();
    for candidate in found {
        if kept.last().is_none_or(|held| candidate.1 < held.1) {
            kept.push(candidate);
        }
    }
    Ok(kept)
}

fn valid(goal: &OptimiseGoal) -> bool {
    let names = goal
        .limits
        .iter()
        .map(|limit| limit.name.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    names.len() == goal.limits.len()
        && names.iter().all(|name| !name.trim().is_empty())
        && goal.limits.len() <= MAX_LIMITS
        && (1..=MAX_STEPS).contains(&goal.max_steps)
}

pub(crate) fn evaluate(
    goal: &OptimiseGoal,
    view: &ViewIrV2,
    rows: &[Row],
) -> Result<OptimiseResult, AnalysisBlocker> {
    let table = Table::new(view, rows, &goal.population)?;
    if !valid(goal) || rows.is_empty() {
        return Err(AnalysisBlocker::InvalidGoal);
    }
    if rows.len() > MAX_ROWS {
        return Err(AnalysisBlocker::TooLarge);
    }
    let first = aim(&table, goal, &goal.aim)?;
    let second = goal
        .trade_off
        .as_ref()
        .map(|other| aim(&table, goal, other))
        .transpose()?;
    let plan = Plan::new(&table, goal)?;
    let empty = plan
        .keys
        .iter()
        .zip(plan.lower.iter().zip(&plan.upper))
        .filter(|(_, (lower, upper))| lower > upper)
        .map(|(key, _)| format!("choice:{key}"))
        .collect::<Vec<_>>();
    if !empty.is_empty() {
        return Ok(OptimiseResult {
            conflicts: empty,
            conflict_status: Some(ConflictStatus::Proved),
            blocker: Some(AnalysisBlocker::NothingFits),
            ..OptimiseResult::default()
        });
    }
    let mut remaining = goal.max_steps;
    let (point, proved) = plan.best(&first, second.as_ref(), None, &mut remaining)?;
    let mut result = match (point, proved) {
        (None, true) => plan.explain(&mut remaining)?,
        (None, false) => OptimiseResult {
            blocker: Some(AnalysisBlocker::StepLimit),
            ..OptimiseResult::default()
        },
        (Some(point), proved) => {
            let points = match &second {
                Some(other) => trade_offs(&plan, &first, other, point, proved, &mut remaining)?
                    .into_iter()
                    .map(|(_, _, point, proved)| (point, proved))
                    .collect(),
                None => vec![(point, proved)],
            };
            let mut options = points
                .iter()
                .map(|(point, proved)| plan.option(point, *proved, &first, second.as_ref()))
                .collect::<Blocked<Vec<_>>>()?;
            for (index, option) in (0_u16..).zip(&mut options) {
                option.index = index;
            }
            OptimiseResult {
                options,
                ..OptimiseResult::default()
            }
        }
    };
    result.steps = goal.max_steps.saturating_sub(remaining);
    Ok(result)
}
