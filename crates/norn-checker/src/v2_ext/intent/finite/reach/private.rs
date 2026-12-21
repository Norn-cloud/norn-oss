use norn_core::{Dec, TurnFuel, Value as Cell};
use norn_ir::v2::core::{Literal, Op};

use super::super::blind::Columns;
use super::{Action, Analysis, FUEL_ERROR, MAX_SAMPLES, Program, Row, sample_shape};

fn candidates(guards: &[&Program], fuel: &mut TurnFuel) -> Analysis<Vec<Cell>> {
    let mut hints = Vec::new();
    for guard in guards {
        let terms = &guard.total_program()?.body.lets;
        fuel.charge(u64::try_from(terms.len()).map_err(|_err| FUEL_ERROR)?)
            .map_err(|_err| FUEL_ERROR)?;
        for term in terms {
            let Op::Const {
                value: Literal::Decimal(literal),
            } = &term.op
            else {
                continue;
            };
            let amount = Dec::parse(literal.as_str()).ok_or("invalid amount")?;
            let n = amount.mantissa();
            for mantissa in [Some(n), n.checked_sub(1), n.checked_add(1)]
                .into_iter()
                .flatten()
            {
                if let Some(value) = Dec::new(mantissa, amount.scale()) {
                    let sample = Cell::Dec(value);
                    if !hints.contains(&sample) {
                        hints.push(sample);
                        if hints.len() == MAX_SAMPLES / 2 {
                            return Ok(hints);
                        }
                    }
                }
            }
        }
    }
    Ok(hints)
}

fn allowed(guards: &[&Program], input: &Row, fuel: &mut TurnFuel) -> Analysis<bool> {
    let before = Row::new();
    for guard in guards {
        if guard.test(&before, input, fuel)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn select(
    action: &Action,
    columns: &Columns,
    rows: &mut [Row],
    fuel: &mut TurnFuel,
) -> Analysis<()> {
    let Some(base) = rows.first() else {
        return Ok(());
    };
    if !columns.active() || action.refusals.is_empty() {
        return Ok(());
    }
    let (shape, guards) = columns.amount_guards(action)?;
    if guards.is_empty() || allowed(&guards, base, fuel)? {
        return Ok(());
    }
    let hints = candidates(&guards, fuel)?;
    for assignment in sample_shape(&shape, &hints)? {
        let mut candidate = base.clone();
        candidate.extend(assignment.clone());
        if allowed(&guards, &candidate, fuel)? {
            for row in rows {
                row.extend(assignment.clone());
            }
            break;
        }
    }
    Ok(())
}
