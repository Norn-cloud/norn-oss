#![doc = " Scalar match-table dispatch construction for unguarded `First`/`Unique`"]
#![doc = " single-column tables."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Rounding;
use norn_ir::v2::matching::{MatchTable, Pat};
use norn_ir::v2::ty::CoreType;

use crate::compiled::{CompiledBlock, CompiledOp, CompiledTallyMeasure, CompiledType};
use crate::pat::CompiledPat;
use crate::value::Value;

#[doc = " One compiled match arm with pre-parsed patterns."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledArm {
    pub(crate) pats: Vec<CompiledPat>,
    pub(crate) guard: Option<CompiledBlock>,
    pub(crate) body: CompiledBlock,
}

#[doc = " Fast O(1) / O(log A) dispatch for unguarded `First`/`Unique` match tables"]
#[doc = " over a single scalar scrutinee column."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScalarDispatch {
    Bool([Option<usize>; 2]),
    Int {
        lo: i64,
        hi: i64,
        ends: Vec<i64>,
        arms: Vec<Option<usize>>,
    },
    Dec {
        scale: u8,
        lo: i128,
        hi: i128,
        rounding: Rounding,
        ends: Vec<i128>,
        arms: Vec<Option<usize>>,
    },
    Text {
        lits: Vec<(String, Option<usize>)>,
        wild: Option<usize>,
    },
}

#[doc = " One compiled match table."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledTable {
    pub(crate) collect: bool,
    pub(crate) width: u64,
    pub(crate) columns: Vec<CompiledType>,
    pub(crate) arms: Vec<CompiledArm>,
    pub(crate) fast_dispatch: Option<ScalarDispatch>,
    #[doc = " Budgeted `norn-match` decision DAG for multi-column, guarded, optional,"]
    #[doc = " and `Collect` tables when compatible with `CompiledPat::matches`."]
    pub(crate) dag: Option<norn_match::CompiledMatch>,
}

#[doc = " Build a `norn-match` decision DAG when `table` has patterns whose decimal"]
#[doc = " bounds and scales match `CompiledPat` semantics identically."]
pub(super) fn build_match_dag(
    table: &MatchTable,
    arms: &[CompiledArm],
) -> Option<norn_match::CompiledMatch> {
    if table.columns.is_empty() || table.arms.is_empty() {
        return None;
    }
    for (col_idx, col_ty) in table.columns.iter().enumerate() {
        for (raw_arm, compiled_arm) in table.arms.iter().zip(arms) {
            let raw_pat = raw_arm.pats.get(col_idx)?;
            let compiled_pat = compiled_arm.pats.get(col_idx)?;
            if !pat_is_dag_compatible(col_ty, raw_pat, compiled_pat) {
                return None;
            }
        }
    }
    norn_match::compile_match(table, norn_match::DEFAULT_MAX_NODES).ok()
}

fn pat_is_dag_compatible(col_ty: &CoreType, raw: &Pat, compiled: &CompiledPat) -> bool {
    match (col_ty, raw, compiled) {
        (
            CoreType::Decimal(dec),
            Pat::DecInterval {
                scale: pat_scale, ..
            },
            CompiledPat::DecInterval(Some(_)),
        ) => *pat_scale == dec.scale,
        (
            CoreType::Quantity(q),
            Pat::DecInterval {
                scale: pat_scale, ..
            },
            CompiledPat::DecInterval(Some(_)),
        ) => *pat_scale == q.amount.scale,
        (
            CoreType::Option { inner },
            Pat::Some { inner: raw_inner },
            CompiledPat::Some(compiled_inner),
        ) => pat_is_dag_compatible(inner, raw_inner, compiled_inner),
        (_, Pat::Wild, _)
        | (
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Enum { .. }
            | CoreType::Text { .. }
            | CoreType::Option { .. },
            _,
            _,
        ) => true,
        _ => false,
    }
}

pub(super) fn build_scalar_dispatch(
    col: &CompiledType,
    raw_table: &MatchTable,
    arms: &[CompiledArm],
) -> Option<ScalarDispatch> {
    match col {
        CompiledType::Bool => {
            let false_arm = arms.iter().position(|arm| {
                arm.pats
                    .first()
                    .is_some_and(|p| p.matches(&Value::Bool(false)))
            });
            let true_arm = arms.iter().position(|arm| {
                arm.pats
                    .first()
                    .is_some_and(|p| p.matches(&Value::Bool(true)))
            });
            Some(ScalarDispatch::Bool([false_arm, true_arm]))
        }
        CompiledType::Int { lo, hi } => Some(build_int_dispatch(*lo, *hi, arms)),
        CompiledType::Dec {
            scale,
            lo,
            hi,
            rounding,
        } => build_dec_dispatch((*scale, *lo, *hi, *rounding), raw_table, arms),
        CompiledType::Enum(_) | CompiledType::Text { .. } => Some(build_text_dispatch(arms)),
        CompiledType::Currency
        | CompiledType::Instant
        | CompiledType::Date
        | CompiledType::Duration
        | CompiledType::Option(_)
        | CompiledType::List { .. }
        | CompiledType::Record(_)
        | CompiledType::JsonExt => None,
    }
}

fn sweep_ranges<T: Ord + Copy>(
    lo: T,
    hi: T,
    intervals: &[(usize, T, T)],
    step_up: impl Fn(T) -> Option<T>,
    step_down: impl Fn(T) -> Option<T>,
) -> (Vec<T>, Vec<Option<usize>>) {
    let mut events: BTreeMap<T, (Vec<usize>, Vec<usize>)> = BTreeMap::new();
    events.entry(lo).or_default();
    for &(arm_idx, from, to) in intervals {
        if from > to {
            continue;
        }
        events.entry(from).or_default().0.push(arm_idx);
        if to < hi
            && let Some(next) = step_up(to)
        {
            events.entry(next).or_default().1.push(arm_idx);
        }
    }
    let keys: Vec<T> = events.keys().copied().collect();
    let mut active: BTreeSet<usize> = BTreeSet::new();
    let mut ends: Vec<T> = Vec::with_capacity(keys.len());
    let mut dispatch_arms: Vec<Option<usize>> = Vec::with_capacity(keys.len());
    let mut next_keys = keys.iter().skip(1);
    for (start, (adds, removes)) in events {
        for idx in removes {
            active.remove(&idx);
        }
        for idx in adds {
            active.insert(idx);
        }
        let end = next_keys.next().and_then(|&s| step_down(s)).unwrap_or(hi);
        let matched = active.first().copied();
        if dispatch_arms.last() == Some(&matched) {
            if let Some(last_end) = ends.last_mut() {
                *last_end = end;
            }
        } else {
            let _ = start;
            ends.push(end);
            dispatch_arms.push(matched);
        }
    }
    (ends, dispatch_arms)
}

fn build_int_dispatch(lo: i64, hi: i64, arms: &[CompiledArm]) -> ScalarDispatch {
    if lo > hi {
        return ScalarDispatch::Int {
            lo,
            hi,
            ends: Vec::new(),
            arms: Vec::new(),
        };
    }
    let mut intervals = Vec::new();
    for (idx, arm) in arms.iter().enumerate() {
        match arm.pats.first() {
            Some(CompiledPat::Wild) => intervals.push((idx, lo, hi)),
            Some(CompiledPat::IntRange { lo: plo, hi: phi }) => {
                let from = (*plo).max(lo);
                let to = (*phi).min(hi);
                if from <= to {
                    intervals.push((idx, from, to));
                }
            }
            _ => {}
        }
    }
    let (ends, dispatch_arms) = sweep_ranges(
        lo,
        hi,
        &intervals,
        |v| v.checked_add(1),
        |v| v.checked_sub(1),
    );
    ScalarDispatch::Int {
        lo,
        hi,
        ends,
        arms: dispatch_arms,
    }
}

fn build_dec_dispatch(
    (scale, lo, hi, rounding): (u8, i128, i128, Rounding),
    raw_table: &MatchTable,
    arms: &[CompiledArm],
) -> Option<ScalarDispatch> {
    if lo > hi {
        return Some(ScalarDispatch::Dec {
            scale,
            lo,
            hi,
            rounding,
            ends: Vec::new(),
            arms: Vec::new(),
        });
    }
    let mut intervals = Vec::new();
    for (idx, (raw_arm, compiled_arm)) in raw_table.arms.iter().zip(arms).enumerate() {
        match raw_arm.pats.first()? {
            Pat::Wild => intervals.push((idx, lo, hi)),
            Pat::DecInterval {
                lo: plo, hi: phi, ..
            } => {
                if !matches!(
                    compiled_arm.pats.first(),
                    Some(CompiledPat::DecInterval(Some(_)))
                ) {
                    continue;
                }
                let from = norn_match::decimal::to_units(
                    plo.as_str(),
                    scale,
                    norn_match::decimal::Round::Ceil,
                )?
                .max(lo);
                let to = norn_match::decimal::to_units(
                    phi.as_str(),
                    scale,
                    norn_match::decimal::Round::Floor,
                )?
                .min(hi);
                if from <= to {
                    intervals.push((idx, from, to));
                }
            }
            Pat::Bool { .. }
            | Pat::IntRange(_)
            | Pat::EnumIn { .. }
            | Pat::TextIn { .. }
            | Pat::None
            | Pat::Some { .. } => return None,
        }
    }
    let (ends, dispatch_arms) = sweep_ranges(
        lo,
        hi,
        &intervals,
        |v| v.checked_add(1),
        |v| v.checked_sub(1),
    );
    Some(ScalarDispatch::Dec {
        scale,
        lo,
        hi,
        rounding,
        ends,
        arms: dispatch_arms,
    })
}

fn build_text_dispatch(arms: &[CompiledArm]) -> ScalarDispatch {
    let mut wild = None;
    let mut first_match: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, arm) in arms.iter().enumerate() {
        match arm.pats.first() {
            Some(CompiledPat::Wild) => {
                wild = Some(idx);
                break;
            }
            Some(CompiledPat::TextIn(values)) => {
                for lit in values {
                    first_match.entry(lit.clone()).or_insert(idx);
                }
            }
            _ => {}
        }
    }
    let lits = first_match
        .into_iter()
        .map(|(lit, idx)| (lit, Some(idx)))
        .collect();
    ScalarDispatch::Text { lits, wild }
}

pub(super) fn block_uses_slot(
    block: &CompiledBlock,
    target: usize,
    tables: &[Option<CompiledTable>],
) -> bool {
    block.result == target
        || block
            .lets
            .iter()
            .any(|binding| op_uses_slot(&binding.op, target, tables))
}

pub(super) fn op_uses_slot(
    op: &CompiledOp,
    target: usize,
    tables: &[Option<CompiledTable>],
) -> bool {
    match op {
        CompiledOp::Const(_)
        | CompiledOp::Param(_)
        | CompiledOp::Read { .. }
        | CompiledOp::Exists { .. } => false,
        CompiledOp::Un { arg: slot, .. }
        | CompiledOp::Take { text: slot, .. }
        | CompiledOp::Tokens { text: slot, .. }
        | CompiledOp::Field { record: slot, .. }
        | CompiledOp::Unwrap { value: slot }
        | CompiledOp::CopySlot { value: slot } => *slot == target,
        CompiledOp::ReadSetting { as_of, .. } => *as_of == Some(target),
        CompiledOp::Bin { lhs: a, rhs: b, .. }
        | CompiledOp::Div { num: a, den: b, .. }
        | CompiledOp::ScaledBinary { lhs: a, rhs: b, .. }
        | CompiledOp::StartsWith { text: a, prefix: b }
        | CompiledOp::DateAddMonths {
            date: a, months: b, ..
        }
        | CompiledOp::DaysBetween { from: a, to: b }
        | CompiledOp::SecondsBetween { from: a, to: b }
        | CompiledOp::AddDays { date: a, days: b }
        | CompiledOp::AddSeconds {
            instant: a,
            seconds: b,
        }
        | CompiledOp::ListConcat { lhs: a, rhs: b, .. } => *a == target || *b == target,
        CompiledOp::IntervalsOverlap {
            a_start,
            a_end,
            b_start,
            b_end,
        } => [*a_start, *a_end, *b_start, *b_end].contains(&target),
        CompiledOp::ResolveLocalTimestamp {
            local,
            zone,
            policy,
        } => [*local, *zone, *policy].contains(&target),
        CompiledOp::Record { field_slots, .. } => field_slots.contains(&target),
        CompiledOp::List { items } => items.contains(&target),
        CompiledOp::Tally {
            list,
            filter,
            measure,
        } => {
            *list == target
                || filter.as_ref().is_some_and(|f| f.rhs == target)
                || matches!(
                    measure,
                    CompiledTallyMeasure::SumCompare { rhs, .. } if *rhs == target
                )
        }
        CompiledOp::If {
            cond,
            then,
            otherwise,
        } => {
            *cond == target
                || block_uses_slot(then, target, tables)
                || block_uses_slot(otherwise, target, tables)
        }
        CompiledOp::Match { table, scrutinees } => {
            scrutinees.contains(&target)
                || tables
                    .get(*table)
                    .and_then(Option::as_ref)
                    .is_some_and(|t| {
                        t.arms.iter().any(|arm| {
                            arm.guard
                                .as_ref()
                                .is_some_and(|g| block_uses_slot(g, target, tables))
                                || block_uses_slot(&arm.body, target, tables)
                        })
                    })
        }
        CompiledOp::Fold {
            list, init, step, ..
        } => *list == target || *init == target || block_uses_slot(step, target, tables),
    }
}
