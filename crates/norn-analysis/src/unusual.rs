use norn_ir::v2::analysis::{AnalysisBlocker, UnusualGoal, UnusualResult, UnusualRow};
use norn_ir::v2::view::ViewIrV2;

use crate::Row;
use crate::exact::{literal, median};
use crate::table::Table;

const MIN_ROWS: usize = 12;
const NORMAL_SPREAD: i128 = 14_826;

pub(crate) fn evaluate(
    goal: &UnusualGoal,
    view: &ViewIrV2,
    rows: &[Row],
) -> Result<UnusualResult, AnalysisBlocker> {
    let table = Table::new(view, rows, &goal.population)?;
    if !(10..=100).contains(&goal.sensitivity_tenths) {
        return Err(AnalysisBlocker::InvalidGoal);
    }
    if rows.len() < MIN_ROWS {
        return Err(AnalysisBlocker::TooLittleHistory);
    }
    let measured = table.measured(&[&goal.measure], goal.currency.as_deref())?;
    let keys = table.text(&goal.key)?;
    if keys.iter().collect::<std::collections::BTreeSet<_>>().len() != keys.len() {
        return Err(AnalysisBlocker::DuplicateKey);
    }
    let column = table.numbers(&goal.measure)?;
    let too_large = || AnalysisBlocker::TooLarge;
    let results = keys
        .into_iter()
        .zip(&column.values)
        .zip(0_u32..)
        .enumerate()
        .map(|(own, ((key, &actual), row))| {
            let mut others = column
                .values
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != own)
                .map(|(_, value)| *value)
                .collect::<Vec<_>>();
            others.sort_unstable();
            let middle = median(&others).ok_or_else(too_large)?;
            let mut distances = others
                .iter()
                .map(|value| value.checked_sub(middle).and_then(i128::checked_abs))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(too_large)?;
            distances.sort_unstable();
            let width = median(&distances)
                .and_then(|spread| spread.checked_mul(NORMAL_SPREAD))
                .and_then(|spread| spread.checked_mul(i128::from(goal.sensitivity_tenths)))
                .and_then(|spread| spread.checked_add(99_999))
                .and_then(|spread| spread.checked_div(100_000))
                .ok_or_else(too_large)?;
            let low = middle.checked_sub(width).ok_or_else(too_large)?;
            let high = middle.checked_add(width).ok_or_else(too_large)?;
            Ok(UnusualRow {
                key,
                row,
                actual: literal(actual, column.scale)?,
                expected_low: literal(low, column.scale)?,
                expected_high: literal(high, column.scale)?,
                unusual: !(low..=high).contains(&actual),
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(UnusualResult {
        measured,
        rows: results,
    })
}
