use std::collections::{BTreeMap, BTreeSet};

use unicode_normalization::UnicodeNormalization as _;

use super::values::{Cell, Dec};
use super::{Outcome, refusal};
use norn_cell::analytics::{
    ColumnKind, PredicateKind, RowPredicate, RuleCheck, TableSchema, row_fuel,
};

const LAW: &str = "bulk.unsupported_law";

#[derive(Debug, Clone)]
pub(super) struct TypedRow {
    pub row: u64,
    pub cells: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeldRow {
    pub row: u64,
    pub reason: String,
    pub rule: Option<String>,
    pub holds: bool,
    pub values: Vec<Option<String>>,
}

pub(super) const fn is_wide(kind: ColumnKind) -> bool {
    matches!(
        kind,
        ColumnKind::Text | ColumnKind::Opaque | ColumnKind::Timestamp | ColumnKind::Date
    )
}

pub(super) fn finding(check: &RuleCheck, row: &TypedRow) -> HeldRow {
    HeldRow {
        row: row.row,
        reason: check.label.clone(),
        rule: Some(check.rule.clone()),
        holds: check.holds(),
        values: row
            .cells
            .iter()
            .map(|c| match c {
                Cell::Dec(v) => Some(v.canonical()),
                Cell::Null | Cell::Text(_) | Cell::Bool(_) | Cell::Instant { .. } => c.text(),
            })
            .collect(),
    }
}

pub(super) struct Checked {
    pub residue: BTreeMap<u64, BTreeSet<String>>,
    pub findings: Vec<HeldRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Val {
    Null,
    Bool(bool),
    Text(String),
    Num(Dec),
}

fn scale_of(table: &TableSchema, node: &RowPredicate) -> Option<u32> {
    match node.kind(table) {
        Some(PredicateKind::Number(scale)) => Some(scale),
        Some(PredicateKind::Null | PredicateKind::Bool | PredicateKind::Text) | None => None,
    }
}

fn eval_node(table: &TableSchema, node: &RowPredicate, cells: &[Cell]) -> Option<Val> {
    use RowPredicate as P;
    let nums =
        |lhs: &P, rhs: &P| match (eval_node(table, lhs, cells)?, eval_node(table, rhs, cells)?) {
            (Val::Num(left), Val::Num(right)) => Some((left, right)),
            (Val::Null | Val::Text(_) | Val::Bool(_), _)
            | (Val::Num(_), Val::Null | Val::Text(_) | Val::Bool(_)) => None,
        };
    Some(match node {
        P::Null => Val::Null,
        P::Bool(flag) => Val::Bool(*flag),
        P::Number(text) => Val::Num(Dec::parse_at(text, scale_of(table, node)?).ok()?),
        P::Text(text) => Val::Text(text.clone()),
        P::Column(id) => match cells.get(table.columns.iter().position(|col| col.id == *id)?)? {
            Cell::Null => Val::Null,
            Cell::Bool(flag) => Val::Bool(*flag),
            Cell::Dec(val) => Val::Num(*val),
            Cell::Text(text) | Cell::Instant { text, .. } => Val::Text(text.clone()),
        },
        P::Not(inner) => match eval_node(table, inner, cells)? {
            Val::Bool(flag) => Val::Bool(!flag),
            Val::Null | Val::Text(_) | Val::Num(_) => return None,
        },
        P::Negate(inner) => match eval_node(table, inner, cells)? {
            Val::Num(val) => Val::Num(Dec {
                m: val.m.checked_neg()?,
                s: val.s,
            }),
            Val::Null | Val::Bool(_) | Val::Text(_) => return None,
        },
        P::Add(lhs, rhs) | P::Subtract(lhs, rhs) | P::Multiply(lhs, rhs) => {
            let (left, right) = nums(lhs, rhs)?;
            let out = if matches!(node, P::Add(..)) {
                left.checked_add(right)?
            } else if matches!(node, P::Subtract(..)) {
                left.checked_add(Dec {
                    m: right.m.checked_neg()?,
                    s: right.s,
                })?
            } else {
                left.checked_mul(right)?
            };
            Val::Num(out)
        }
        P::Equal(lhs, rhs) | P::NotEqual(lhs, rhs) => {
            let same = match (eval_node(table, lhs, cells)?, eval_node(table, rhs, cells)?) {
                (Val::Null, Val::Null) => true,
                (Val::Null, _) | (_, Val::Null) => false,
                (Val::Num(left), Val::Num(right)) => left.compare(right).is_eq(),
                (Val::Text(left), Val::Text(right)) => left == right,
                (Val::Bool(left), Val::Bool(right)) => left == right,
                (Val::Num(_), Val::Text(_) | Val::Bool(_))
                | (Val::Text(_), Val::Num(_) | Val::Bool(_))
                | (Val::Bool(_), Val::Num(_) | Val::Text(_)) => return None,
            };
            Val::Bool(same == matches!(node, P::Equal(..)))
        }
        P::Less(lhs, rhs)
        | P::LessOrEqual(lhs, rhs)
        | P::Greater(lhs, rhs)
        | P::GreaterOrEqual(lhs, rhs) => {
            let (left, right) = nums(lhs, rhs)?;
            let ord = left.compare(right);
            Val::Bool(if matches!(node, P::Less(..)) {
                ord.is_lt()
            } else if matches!(node, P::LessOrEqual(..)) {
                ord.is_le()
            } else if matches!(node, P::Greater(..)) {
                ord.is_gt()
            } else {
                ord.is_ge()
            })
        }
        P::And(lhs, rhs) | P::Or(lhs, rhs) => {
            let (Val::Bool(left), Val::Bool(right)) =
                (eval_node(table, lhs, cells)?, eval_node(table, rhs, cells)?)
            else {
                return None;
            };
            Val::Bool(if matches!(node, P::And(..)) {
                left && right
            } else {
                left || right
            })
        }
        P::Conditional(cond, then_b, else_b) => {
            let branch = match eval_node(table, cond, cells)? {
                Val::Bool(true) => eval_node(table, then_b, cells)?,
                Val::Bool(false) | Val::Null => eval_node(table, else_b, cells)?,
                Val::Text(_) | Val::Num(_) => return None,
            };
            match (branch, scale_of(table, node)) {
                (Val::Num(val), Some(scale)) => Val::Num(val.rescale(scale)?),
                (val, _) => val,
            }
        }
    })
}

fn guards(table: &TableSchema, node: &RowPredicate, cells: &[Cell]) -> bool {
    use RowPredicate as P;
    let in_range = || match (eval_node(table, node, cells), scale_of(table, node)) {
        (Some(Val::Num(val)), Some(scale)) => val.rescale(scale).is_some_and(Dec::in_bulk_range),
        (None | Some(Val::Null | Val::Text(_) | Val::Bool(_)), _) | (Some(Val::Num(_)), None) => {
            false
        }
    };
    let nfc = || matches!(eval_node(table, node, cells), Some(Val::Text(text)) if text.nfc().eq(text.chars()));
    match node {
        P::Null | P::Bool(_) => true,
        P::Number(_) => in_range(),
        P::Text(_) => nfc(),
        P::Column(_) => match node.kind(table) {
            Some(PredicateKind::Number(_)) => in_range(),
            Some(PredicateKind::Text) => nfc(),
            Some(PredicateKind::Null | PredicateKind::Bool) | None => true,
        },
        P::Not(inner) | P::Negate(inner) => guards(table, inner, cells),
        P::Add(l, r) | P::Subtract(l, r) | P::Multiply(l, r) => {
            in_range() && guards(table, l, cells) && guards(table, r, cells)
        }
        P::Equal(l, r)
        | P::NotEqual(l, r)
        | P::Less(l, r)
        | P::LessOrEqual(l, r)
        | P::Greater(l, r)
        | P::GreaterOrEqual(l, r)
        | P::And(l, r)
        | P::Or(l, r) => guards(table, l, cells) && guards(table, r, cells),
        P::Conditional(c, a, b) => {
            guards(table, c, cells) && guards(table, a, cells) && guards(table, b, cells)
        }
    }
}

fn data_fuel(node: &RowPredicate, table: &TableSchema, cells: &[Cell]) -> u128 {
    use RowPredicate as P;
    let shallow = |sub: &P| match sub {
        P::Text(t) => u128::try_from(t.len().max(1)).unwrap_or(u128::MAX),
        P::Column(id) if sub.kind(table) == Some(PredicateKind::Text) => table
            .columns
            .iter()
            .position(|c| c.id == *id)
            .and_then(|i| cells.get(i))
            .and_then(Cell::as_str)
            .map_or(0, |t| u128::try_from(t.len()).unwrap_or(u128::MAX)),
        P::Conditional(_, a, b) => data_fuel(a, table, cells).max(data_fuel(b, table, cells)),
        P::Null
        | P::Bool(_)
        | P::Number(_)
        | P::Column(_)
        | P::Not(_)
        | P::Negate(_)
        | P::Add(..)
        | P::Subtract(..)
        | P::Multiply(..)
        | P::Equal(..)
        | P::NotEqual(..)
        | P::Less(..)
        | P::LessOrEqual(..)
        | P::Greater(..)
        | P::GreaterOrEqual(..)
        | P::And(..)
        | P::Or(..) => 1,
    };
    match node {
        P::Null | P::Bool(_) | P::Number(_) | P::Text(_) | P::Column(_) => 0,
        P::Not(i) | P::Negate(i) => data_fuel(i, table, cells),
        P::Conditional(c, a, b) => data_fuel(c, table, cells)
            .saturating_add(data_fuel(a, table, cells))
            .saturating_add(data_fuel(b, table, cells)),
        P::Add(a, b)
        | P::Subtract(a, b)
        | P::Multiply(a, b)
        | P::Equal(a, b)
        | P::NotEqual(a, b)
        | P::Less(a, b)
        | P::LessOrEqual(a, b)
        | P::Greater(a, b)
        | P::GreaterOrEqual(a, b)
        | P::And(a, b)
        | P::Or(a, b) => data_fuel(a, table, cells)
            .saturating_add(shallow(a))
            .saturating_add(data_fuel(b, table, cells))
            .saturating_add(shallow(b)),
    }
}

pub(super) fn check_rules(
    table: &TableSchema,
    checks: &[RuleCheck],
    rows: &[TypedRow],
) -> Outcome<Checked> {
    let mut checked = Checked {
        residue: BTreeMap::new(),
        findings: Vec::new(),
    };
    if checks.is_empty() {
        return Ok(checked);
    }
    let col_idx: BTreeMap<&str, usize> = table
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), i))
        .collect();
    let mut typed = Vec::with_capacity(checks.len());
    for check in checks {
        let mut reads = BTreeSet::new();
        if let Some(pred) = &check.predicate {
            let must_bool = |n: &RowPredicate, what: &str| match n.kind(table) {
                None => Err(refusal(LAW, "a rule the engine does not type")),
                Some(PredicateKind::Bool) => Ok(()),
                Some(PredicateKind::Null | PredicateKind::Text | PredicateKind::Number(_)) => {
                    Err(refusal(LAW, format!("a rule whose {what} is not Boolean")))
                }
            };
            must_bool(pred, "predicate")?;
            let mut names = pred.reads();
            if let Some(cond) = &check.condition {
                must_bool(cond, "condition")?;
                names.extend(cond.reads());
            }
            reads.extend(
                names
                    .iter()
                    .filter_map(|name| col_idx.get(name.as_str()).copied()),
            );
        }
        typed.push((check, reads));
    }
    let (lowered, budget) = (
        typed.iter().all(|(c, _)| c.predicate.is_some()),
        u128::from(row_fuel()),
    );
    for row in rows {
        let over = lowered
            && typed.iter().fold(0_u128, |acc, (c, _)| {
                acc.saturating_add(u128::from(c.fuel))
                    .saturating_add(
                        c.predicate
                            .as_ref()
                            .map_or(0, |p| data_fuel(p, table, &row.cells)),
                    )
                    .saturating_add(
                        c.condition
                            .as_ref()
                            .map_or(0, |p| data_fuel(p, table, &row.cells)),
                    )
            }) > budget;
        for (check, reads) in &typed {
            match decide(check, reads, table, &row.cells, over) {
                None => {
                    checked
                        .residue
                        .entry(row.row)
                        .or_default()
                        .insert(check.rule.clone());
                }
                Some(true) => checked.findings.push(finding(check, row)),
                Some(false) => {}
            }
        }
    }
    Ok(checked)
}

fn decide(
    check: &RuleCheck,
    reads: &BTreeSet<usize>,
    table: &TableSchema,
    cells: &[Cell],
    over: bool,
) -> Option<bool> {
    let pred = check.predicate.as_ref()?;
    if over
        || reads
            .iter()
            .any(|idx| !cells.get(*idx).is_some_and(Cell::is_present))
    {
        return None;
    }
    let mut ok = guards(table, pred, cells);
    let cond = match &check.condition {
        Some(cond_node) => {
            ok &= guards(table, cond_node, cells);
            match eval_node(table, cond_node, cells)? {
                Val::Bool(flag) => Some(flag),
                Val::Null | Val::Text(_) | Val::Num(_) => return None,
            }
        }
        None => None,
    };
    let Val::Bool(value) = eval_node(table, pred, cells)? else {
        return None;
    };
    ok.then_some(cond.unwrap_or(true) && value != check.expect.as_bool())
}
