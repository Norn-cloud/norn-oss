use std::collections::BTreeMap;

use norn_ir::v2::analysis::{
    AnalysisBlocker, Compared, Contribution, PriceQuantity, PriceQuantitySplit, VarianceGoal,
    VarianceResult,
};
use norn_ir::v2::view::ViewIrV2;

use crate::Row;
use crate::exact::literal;
use crate::table::{Column, Table};

const MAX_FIELDS: usize = 8;

type Blocked<T> = Result<T, AnalysisBlocker>;

struct Change {
    before: i128,
    after: i128,
    price: i128,
}

fn sum(values: impl Iterator<Item = Option<i128>>) -> Blocked<i128> {
    values
        .into_iter()
        .try_fold(0_i128, |sum, value| sum.checked_add(value?))
        .ok_or(AnalysisBlocker::TooLarge)
}

fn pair(table: &Table<'_>, before: &str, after: &str) -> Blocked<(Column, Column)> {
    let columns = (table.numbers(before)?, table.numbers(after)?);
    if columns.0.scale == columns.1.scale {
        Ok(columns)
    } else {
        Err(AnalysisBlocker::MixedUnits)
    }
}

fn priced(
    table: &Table<'_>,
    before: &PriceQuantity,
    after: &PriceQuantity,
) -> Blocked<(Vec<Change>, u8)> {
    let prices = pair(table, &before.price, &after.price)?;
    let quantities = pair(table, &before.quantity, &after.quantity)?;
    let scale = prices
        .0
        .scale
        .checked_add(quantities.0.scale)
        .ok_or(AnalysisBlocker::TooLarge)?;
    let changes = prices
        .0
        .values
        .iter()
        .zip(&prices.1.values)
        .zip(quantities.0.values.iter().zip(&quantities.1.values))
        .map(|((&p0, &p1), (&q0, &q1))| {
            Some(Change {
                before: p0.checked_mul(q0)?,
                after: p1.checked_mul(q1)?,
                price: p1.checked_sub(p0)?.checked_mul(q1)?,
            })
        })
        .collect::<Option<_>>()
        .ok_or(AnalysisBlocker::TooLarge)?;
    Ok((changes, scale))
}

pub(crate) fn evaluate(
    goal: &VarianceGoal,
    view: &ViewIrV2,
    rows: &[Row],
) -> Result<VarianceResult, AnalysisBlocker> {
    let table = Table::new(view, rows, &goal.population)?;
    if rows.is_empty() || goal.fields.is_empty() || goal.fields.len() > MAX_FIELDS {
        return Err(AnalysisBlocker::InvalidGoal);
    }
    let currency = goal.currency.as_deref();
    let (measured, changes, scale, split) = match &goal.compared {
        Compared::Total { before, after } => {
            let measured = table.measured(&[before, after], currency)?;
            let (old, new) = pair(&table, before, after)?;
            let changes = old
                .values
                .iter()
                .zip(&new.values)
                .map(|(&before, &after)| Change {
                    before,
                    after,
                    price: 0,
                })
                .collect::<Vec<_>>();
            (measured, changes, old.scale, false)
        }
        Compared::PriceQuantity { before, after } => {
            table.measured(&[&before.quantity, &after.quantity], currency)?;
            let measured = table.measured(&[&before.price, &after.price], currency)?;
            let (changes, scale) = priced(&table, before, after)?;
            (measured, changes, scale, true)
        }
    };
    let deltas = changes
        .iter()
        .map(|change| change.after.checked_sub(change.before))
        .collect::<Option<Vec<_>>>()
        .ok_or(AnalysisBlocker::TooLarge)?;
    let delta = sum(deltas.iter().copied().map(Some))?;
    let mut contributions = Vec::new();
    for field in &goal.fields {
        let mut members = BTreeMap::<String, (i128, Vec<u32>)>::new();
        for ((index, value), &delta) in (0_u32..).zip(table.text(field)?).zip(&deltas) {
            let entry = members.entry(value).or_default();
            entry.0 = entry
                .0
                .checked_add(delta)
                .ok_or(AnalysisBlocker::TooLarge)?;
            entry.1.push(index);
        }
        for (value, (delta, rows)) in members {
            contributions.push(Contribution {
                field: field.clone(),
                value,
                delta: literal(delta, scale)?,
                rows,
            });
        }
    }
    let price = sum(changes.iter().map(|change| Some(change.price)))?;
    Ok(VarianceResult {
        measured,
        before: literal(sum(changes.iter().map(|c| Some(c.before)))?, scale)?,
        after: literal(sum(changes.iter().map(|c| Some(c.after)))?, scale)?,
        delta: literal(delta, scale)?,
        split: split
            .then(|| {
                Ok(PriceQuantitySplit {
                    price: literal(price, scale)?,
                    quantity: literal(
                        delta.checked_sub(price).ok_or(AnalysisBlocker::TooLarge)?,
                        scale,
                    )?,
                })
            })
            .transpose()?,
        contributions,
    })
}
