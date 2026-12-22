use norn_ir::v2::analysis::{
    AnalysisBlocker, ForecastError, ForecastGoal, ForecastModel, ForecastPoint, ForecastResult,
    HistoryBasis, Observed,
};
use norn_ir::v2::view::ViewIrV2;

use crate::Row;
use crate::exact::{divide_nearest, literal, median};
use crate::table::Table;

const MODELS: [ForecastModel; 6] = [
    ForecastModel::Simple,
    ForecastModel::RecentAverage,
    ForecastModel::SeasonalMedian,
    ForecastModel::SeasonalDrift,
    ForecastModel::SmoothedSlow,
    ForecastModel::SmoothedFast,
];
const MIN_CHOOSING: usize = 6;
const MIN_TESTING: usize = 6;
const MAX_HISTORY: usize = 1024;
const MAX_HORIZON: usize = 64;
const FINE: i128 = 1 << 20;

type Blocked<T> = Result<T, AnalysisBlocker>;

struct Series {
    periods: Vec<i32>,
    rows: Vec<u32>,
    values: Vec<i128>,
    known: Option<Vec<i64>>,
    scale: u8,
}

fn average(values: &[i128]) -> Option<i128> {
    let sum = values
        .iter()
        .try_fold(0_i128, |sum, &value| sum.checked_add(value))?;
    divide_nearest(sum, i128::try_from(values.len()).ok()?)
}

fn seasonal(history: &[i128], season: usize, step: usize) -> Option<i128> {
    let phase = step.checked_sub(1)?.checked_rem(season)?;
    let start = history.len().checked_sub(season)?;
    history.get(start.checked_add(phase)?).copied()
}

fn smoothed(history: &[i128], step: usize, tenths: i128) -> Option<i128> {
    let mut values = history.iter();
    let mut level = values.next()?.checked_mul(FINE)?;
    let mut trend = 0_i128;
    let rest = 10_i128.checked_sub(tenths)?;
    let damp = |value: i128| divide_nearest(value.checked_mul(9)?, 10);
    for &value in values {
        let ahead = level.checked_add(damp(trend)?)?;
        let next = divide_nearest(
            value
                .checked_mul(FINE)?
                .checked_mul(tenths)?
                .checked_add(ahead.checked_mul(rest)?)?,
            10,
        )?;
        let moved = next.checked_sub(level)?;
        trend = divide_nearest(moved.checked_add(damp(trend)?.checked_mul(9)?)?, 10)?;
        level = next;
    }
    let mut carried = trend;
    for _ in 0..step {
        carried = damp(carried)?;
        level = level.checked_add(carried)?;
    }
    divide_nearest(level, FINE)
}

fn predict(
    model: ForecastModel,
    history: &[i128],
    season: usize,
    horizon: usize,
) -> Option<Vec<i128>> {
    let floor = history.iter().all(|value| *value >= 0);
    (1..=horizon)
        .map(|step| {
            let value = match model {
                ForecastModel::Simple => seasonal(history, season, step),
                ForecastModel::RecentAverage => {
                    let window = season.max(4).min(history.len());
                    average(history.get(history.len().checked_sub(window)?..)?)
                }
                ForecastModel::SeasonalMedian => {
                    let phase = step.checked_sub(1)?.checked_rem(season)?;
                    let mut same = history
                        .rchunks_exact(season)
                        .take(5)
                        .filter_map(|block| block.get(phase).copied())
                        .collect::<Vec<_>>();
                    same.sort_unstable();
                    median(&same)
                }
                ForecastModel::SeasonalDrift => {
                    let blocks = history.len().checked_div(season)?.checked_sub(1)?;
                    let last = history.get(history.len().checked_sub(season)?..)?;
                    let oldest = history.len().checked_sub(season.checked_mul(2)?)?;
                    let previous = history.get(oldest..oldest.checked_add(season)?)?;
                    let change = average(last)?.checked_sub(average(previous)?)?;
                    let ahead = step.checked_sub(1)?.checked_div(season)?.checked_add(1)?;
                    (blocks > 0)
                        .then(|| {
                            seasonal(history, season, step)?
                                .checked_add(change.checked_mul(i128::try_from(ahead).ok()?)?)
                        })
                        .flatten()
                }
                ForecastModel::SmoothedSlow => smoothed(history, step, 2),
                ForecastModel::SmoothedFast => smoothed(history, step, 6),
            }?;
            Some(if floor { value.max(0) } else { value })
        })
        .collect()
}

fn read(goal: &ForecastGoal, table: &Table<'_>) -> Blocked<Series> {
    let periods = table.whole(&goal.period)?;
    let measure = table.numbers(&goal.measure)?;
    let known = goal
        .known_at
        .as_deref()
        .map(|name| table.whole(name))
        .transpose()?;
    let mut entries = Vec::new();
    for ((index, row), (&period, &value)) in (0_usize..)
        .zip(0_u32..)
        .zip(periods.iter().zip(&measure.values))
    {
        let period = i32::try_from(period).map_err(|_error| AnalysisBlocker::InvalidValue)?;
        let known = known.as_ref().and_then(|known| known.get(index)).copied();
        if period <= goal.through {
            entries.push((period, value, known, row));
        }
    }
    entries.sort_unstable();
    for pair in entries.windows(2) {
        if let [before, after] = pair {
            if before.0 == after.0 {
                return Err(AnalysisBlocker::DuplicateKey);
            }
            if before.0.checked_add(1) != Some(after.0) {
                return Err(AnalysisBlocker::MissingPeriod);
            }
        }
    }
    match entries.last() {
        None => return Err(AnalysisBlocker::TooLittleHistory),
        Some(last) if last.0 != goal.through => return Err(AnalysisBlocker::MissingPeriod),
        Some(_) => {}
    }
    if entries.len() > MAX_HISTORY {
        return Err(AnalysisBlocker::TooLarge);
    }
    Ok(Series {
        periods: entries.iter().map(|entry| entry.0).collect(),
        rows: entries.iter().map(|entry| entry.3).collect(),
        values: entries.iter().map(|entry| entry.1).collect(),
        known: known.map(|_| entries.iter().filter_map(|entry| entry.2).collect()),
        scale: measure.scale,
    })
}

fn no_leakage(series: &Series, origins: std::ops::RangeInclusive<usize>) -> Blocked<()> {
    let Some(known) = &series.known else {
        return Ok(());
    };
    for origin in origins {
        let last = origin
            .checked_sub(1)
            .and_then(|index| series.periods.get(index))
            .ok_or(AnalysisBlocker::TooLittleHistory)?;
        if known
            .iter()
            .take(origin)
            .any(|known| *known > i64::from(*last))
        {
            return Err(AnalysisBlocker::TimeLeakage);
        }
    }
    Ok(())
}

fn misses(
    model: ForecastModel,
    series: &Series,
    (season, horizon): (usize, usize),
    origins: std::ops::RangeInclusive<usize>,
) -> Blocked<Vec<Vec<i128>>> {
    let mut steps = vec![Vec::new(); horizon];
    for origin in origins {
        let (history, future) = series
            .values
            .split_at_checked(origin)
            .ok_or(AnalysisBlocker::TooLittleHistory)?;
        let predicted =
            predict(model, history, season, horizon).ok_or(AnalysisBlocker::TooLarge)?;
        for ((column, predicted), actual) in steps.iter_mut().zip(predicted).zip(future) {
            column.push(
                actual
                    .checked_sub(predicted)
                    .and_then(i128::checked_abs)
                    .ok_or(AnalysisBlocker::TooLarge)?,
            );
        }
    }
    Ok(steps)
}

fn total(steps: &[Vec<i128>]) -> Blocked<i128> {
    steps
        .iter()
        .flatten()
        .try_fold(0_i128, |sum, &miss| sum.checked_add(miss))
        .ok_or(AnalysisBlocker::TooLarge)
}

fn widths(steps: &[Vec<i128>]) -> Option<Vec<i128>> {
    let mut widest = 0;
    steps
        .iter()
        .map(|column| {
            let mut sorted = column.clone();
            sorted.sort_unstable();
            let rank = sorted
                .len()
                .checked_add(1)?
                .checked_mul(8)?
                .div_ceil(10)
                .checked_sub(1)?;
            widest = widest.max(*sorted.get(rank)?);
            Some(widest)
        })
        .collect()
}

fn span(series: &Series, first: usize, last: usize) -> Blocked<[i32; 2]> {
    series
        .periods
        .get(first)
        .zip(series.periods.get(last))
        .map(|(&first, &last)| [first, last])
        .ok_or(AnalysisBlocker::TooLittleHistory)
}

pub(crate) fn evaluate(
    goal: &ForecastGoal,
    view: &ViewIrV2,
    rows: &[Row],
) -> Result<ForecastResult, AnalysisBlocker> {
    let table = Table::new(view, rows, &goal.population)?;
    let (season, horizon) = (usize::from(goal.season), usize::from(goal.horizon));
    if season == 0
        || !(1..=MAX_HORIZON).contains(&horizon)
        || goal.min_inside_bps > 10_000
        || goal.period == goal.measure
        || goal.through.checked_add(i32::from(goal.horizon)).is_none()
    {
        return Err(AnalysisBlocker::InvalidGoal);
    }
    let measured = table.measured(&[&goal.measure], goal.currency.as_deref())?;
    let series = read(goal, &table)?;
    let short = || AnalysisBlocker::TooLittleHistory;
    let first = season.checked_mul(2).ok_or_else(short)?.max(MIN_CHOOSING);
    let last = series.values.len().checked_sub(horizon).ok_or_else(short)?;
    let available = last
        .checked_sub(first)
        .and_then(|gap| gap.checked_add(1))
        .and_then(|count| count.checked_sub(horizon.checked_sub(1)?))
        .filter(|count| *count >= MIN_CHOOSING.saturating_add(MIN_TESTING))
        .ok_or_else(short)?;
    let choosing = available.checked_div(2).ok_or_else(short)?;
    let chosen_last = first
        .checked_add(choosing)
        .and_then(|end| end.checked_sub(1))
        .ok_or_else(short)?;
    let tested_first = chosen_last.checked_add(horizon).ok_or_else(short)?;
    let (choose, test) = (first..=chosen_last, tested_first..=last);
    no_leakage(&series, first..=last)?;
    no_leakage(&series, series.values.len()..=series.values.len())?;

    let shape = (season, horizon);
    let mut ranked = MODELS
        .into_iter()
        .map(|model| {
            let steps = misses(model, &series, shape, choose.clone())?;
            Ok((total(&steps)?, model, steps))
        })
        .collect::<Blocked<Vec<_>>>()?;
    ranked.sort_by_key(|(total, model, _)| (*total, *model));
    let (_, model, chosen_steps) = ranked.into_iter().next().ok_or_else(short)?;
    let tested = misses(model, &series, shape, test.clone())?;
    let simple = misses(ForecastModel::Simple, &series, shape, test)?;
    let limits = widths(&chosen_steps).ok_or_else(short)?;
    let inside = tested
        .iter()
        .zip(&limits)
        .flat_map(|(column, limit)| column.iter().filter(move |miss| *miss <= limit))
        .count();
    let count = tested.iter().map(Vec::len).sum::<usize>();
    let (model_total, simple_total) = (total(&tested)?, total(&simple)?);
    let mean_scale = series.scale.saturating_add(2);
    let mean = |total: i128| {
        total
            .checked_mul(100)
            .zip(i128::try_from(count).ok())
            .and_then(|(total, count)| divide_nearest(total, count))
            .ok_or(AnalysisBlocker::TooLarge)
            .and_then(|mean| literal(mean, mean_scale))
    };
    let reliable =
        inside.saturating_mul(10_000) >= count.saturating_mul(usize::from(goal.min_inside_bps));
    let blocker = if model_total > simple_total {
        Some(AnalysisBlocker::WorseThanSimple)
    } else if reliable {
        None
    } else {
        Some(AnalysisBlocker::UnreliableRange)
    };
    let points = if blocker.is_some() {
        Vec::new()
    } else {
        let all = misses(model, &series, shape, first..=last)?;
        let limits = widths(&all).ok_or_else(short)?;
        let floor = series.values.iter().all(|value| *value >= 0);
        let middle =
            predict(model, &series.values, season, horizon).ok_or(AnalysisBlocker::TooLarge)?;
        (1_i32..)
            .zip(middle.into_iter().zip(limits))
            .map(|(step, (mid, width))| {
                let low = mid.checked_sub(width).ok_or(AnalysisBlocker::TooLarge)?;
                let high = mid.checked_add(width).ok_or(AnalysisBlocker::TooLarge)?;
                Ok(ForecastPoint {
                    period: goal
                        .through
                        .checked_add(step)
                        .ok_or(AnalysisBlocker::InvalidGoal)?,
                    low: literal(if floor { low.max(0) } else { low }, series.scale)?,
                    mid: literal(mid, series.scale)?,
                    high: literal(high, series.scale)?,
                })
            })
            .collect::<Blocked<_>>()?
    };
    Ok(ForecastResult {
        measured,
        through: goal.through,
        model,
        history: series
            .periods
            .iter()
            .zip(&series.values)
            .zip(&series.rows)
            .map(|((&period, &value), &row)| {
                Ok(Observed {
                    period,
                    row,
                    actual: literal(value, series.scale)?,
                })
            })
            .collect::<Blocked<_>>()?,
        history_basis: if series.known.is_some() {
            HistoryBasis::KnownAt
        } else {
            HistoryBasis::AsCorrected
        },
        chosen_on: span(
            &series,
            first,
            chosen_last
                .checked_add(horizon)
                .and_then(|end| end.checked_sub(1))
                .ok_or_else(short)?,
        )?,
        tested_on: span(&series, tested_first, series.values.len().saturating_sub(1))?,
        points,
        error: ForecastError {
            model: mean(model_total)?,
            simple: mean(simple_total)?,
            tested: u32::try_from(count).map_err(|_error| AnalysisBlocker::TooLarge)?,
            inside_range: u32::try_from(inside).map_err(|_error| AnalysisBlocker::TooLarge)?,
        },
        blocker,
    })
}
