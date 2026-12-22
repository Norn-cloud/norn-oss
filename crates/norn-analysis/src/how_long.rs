use std::collections::BTreeMap;

use norn_ir::v2::analysis::{AnalysisBlocker, HowLongGoal, HowLongResult, StillOpen};
use norn_ir::v2::view::ViewIrV2;

use crate::Row;
use crate::exact::divide_nearest;
use crate::table::Table;

const MIN_ENDED: u32 = 10;
const UNIT: i128 = 1_000_000_000_000;

fn root(value: i128) -> Option<i128> {
    u128::try_from(value)
        .ok()
        .and_then(|value| i128::try_from(value.isqrt()).ok())
}

fn bps(value: i128) -> Option<u16> {
    u16::try_from(divide_nearest(
        value.clamp(0, UNIT).checked_mul(10_000)?,
        UNIT,
    )?)
    .ok()
}

fn curve(durations: &BTreeMap<u32, (u32, u32)>, cases: u32) -> Option<Vec<StillOpen>> {
    let mut at_risk = cases;
    let mut open = UNIT;
    let mut spread = 0_i128;
    let mut out = Vec::new();
    for (&after, &(ended, unfinished)) in durations {
        if ended > 0 {
            let risk = i128::from(at_risk);
            let left = risk.checked_sub(i128::from(ended))?;
            open = divide_nearest(open.checked_mul(left)?, risk)?;
            let margin = if left == 0 {
                0
            } else {
                spread = spread.checked_add(divide_nearest(
                    UNIT.checked_mul(i128::from(ended))?,
                    risk.checked_mul(left)?,
                )?)?;
                let error = root(spread.checked_mul(UNIT)?)?;
                divide_nearest(
                    divide_nearest(open.checked_mul(error)?, UNIT)?.checked_mul(196)?,
                    100,
                )?
            };
            out.push(StillOpen {
                after,
                at_risk,
                ended,
                open_bps: bps(open)?,
                low_bps: bps(open.checked_sub(margin)?)?,
                high_bps: bps(open.checked_add(margin)?)?,
            });
        }
        at_risk = at_risk.checked_sub(ended)?.checked_sub(unfinished)?;
    }
    Some(out)
}

pub(crate) fn evaluate(
    goal: &HowLongGoal,
    view: &ViewIrV2,
    rows: &[Row],
) -> Result<HowLongResult, AnalysisBlocker> {
    let table = Table::new(view, rows, &goal.population)?;
    let keys = table.text(&goal.key)?;
    if keys.iter().collect::<std::collections::BTreeSet<_>>().len() != keys.len() {
        return Err(AnalysisBlocker::DuplicateKey);
    }
    let through = i64::from(goal.through);
    let mut durations = BTreeMap::<u32, (u32, u32)>::new();
    let (mut cases, mut unfinished) = (0_u32, 0_u32);
    for (started, ended) in table
        .whole(&goal.started)?
        .into_iter()
        .zip(table.optional_whole(&goal.ended)?)
    {
        if started > through {
            continue;
        }
        let finished = ended.filter(|ended| *ended <= through);
        let length = finished
            .unwrap_or(through)
            .checked_sub(started)
            .and_then(|length| u32::try_from(length).ok())
            .ok_or(AnalysisBlocker::InvalidValue)?;
        let entry = durations.entry(length).or_default();
        if finished.is_some() {
            entry.0 = entry.0.saturating_add(1);
        } else {
            entry.1 = entry.1.saturating_add(1);
            unfinished = unfinished.saturating_add(1);
        }
        cases = cases.saturating_add(1);
    }
    if cases.saturating_sub(unfinished) < MIN_ENDED {
        return Err(AnalysisBlocker::TooLittleHistory);
    }
    let curve = curve(&durations, cases).ok_or(AnalysisBlocker::TooLarge)?;
    Ok(HowLongResult {
        cases,
        unfinished,
        half_done_after: curve
            .iter()
            .find(|point| point.open_bps <= 5_000)
            .map(|point| point.after),
        curve,
    })
}
