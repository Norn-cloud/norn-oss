//! Per-site trap admission for governing `LawIR` Core programs.
//!
//! Laws must stay within their declared fuel bound and reject arithmetic,
//! range, division, unwrap, and collection/text overflow traps. Row-dependent
//! validation traps on [`Op::IntervalsOverlap`] and
//! [`Op::ResolveLocalTimestamp`] and declared [`Op::ReadSetting`] reads are
//! admitted per trap site only when statically valid and genuinely
//! row-dependent; malformed rows still fail closed at evaluation time.

use std::collections::{BTreeMap, BTreeSet};

mod calendar;

use norn_expr::temporal::{
    DstPolicy, resolve_local_timestamp, validate_local_timestamp, validate_timezone,
};
use norn_ir::LawSettingBinding;
use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, TrapKind, TrapSite};
use norn_ir::v2::idx::{TableId, ValueId};
use norn_ir::v2::ty::CoreType;

use crate::obligations::prove::congruence::CongruenceClosure;

struct LawValueIndex<'a> {
    bindings: BTreeMap<ValueId, &'a Let>,
    row_deps: BTreeSet<ValueId>,
}

impl LawValueIndex<'_> {
    fn is_row_dep(&self, id: ValueId) -> bool {
        self.row_deps.contains(&id)
    }
}

fn visit_row_deps<'a>(block: &'a Block, program: &'a CoreProgram, index: &mut LawValueIndex<'a>) {
    for binding in &block.lets {
        index.bindings.insert(binding.id, binding);
        if op_row_dependent(&binding.op, program, index) {
            index.row_deps.insert(binding.id);
        }
    }
}

fn op_row_dependent<'a>(
    op: &'a Op,
    program: &'a CoreProgram,
    index: &mut LawValueIndex<'a>,
) -> bool {
    match op {
        Op::Read { .. } | Op::Exists { .. } | Op::ReadSetting { .. } | Op::Param { .. } => true,
        Op::Const { .. } => false,
        Op::Un { arg, .. }
        | Op::Unwrap { value: arg }
        | Op::Field { record: arg, .. }
        | Op::Take { text: arg, .. }
        | Op::Tokens { text: arg, .. }
        | Op::Declassify { value: arg, .. }
        | Op::Endorse { value: arg, .. } => index.row_deps.contains(arg),
        Op::Bin { lhs: a, rhs: b, .. }
        | Op::Div { num: a, den: b, .. }
        | Op::DateAddMonths {
            date: a, months: b, ..
        }
        | Op::StartsWith { text: a, prefix: b }
        | Op::DaysBetween { from: a, to: b }
        | Op::SecondsBetween { from: a, to: b }
        | Op::AddDays { date: a, days: b }
        | Op::AddSeconds {
            instant: a,
            seconds: b,
        }
        | Op::ListConcat { lhs: a, rhs: b }
        | Op::ScaledBinary { lhs: a, rhs: b, .. } => {
            index.row_deps.contains(a) || index.row_deps.contains(b)
        }
        Op::Tally {
            list,
            filter,
            measure,
        } => crate::v2_ext::tally_operands(*list, filter.as_ref(), measure)
            .iter()
            .any(|id| index.row_deps.contains(id)),
        Op::ResolveLocalTimestamp {
            local,
            zone,
            policy,
        } => {
            index.row_deps.contains(local)
                || index.row_deps.contains(zone)
                || index.row_deps.contains(policy)
        }
        Op::IntervalsOverlap {
            a_start,
            a_end,
            b_start,
            b_end,
        } => {
            index.row_deps.contains(a_start)
                || index.row_deps.contains(a_end)
                || index.row_deps.contains(b_start)
                || index.row_deps.contains(b_end)
        }
        Op::Record { fields } => fields.values().any(|id| index.row_deps.contains(id)),
        Op::List { items } => items.iter().any(|id| index.row_deps.contains(id)),
        Op::If {
            cond,
            then,
            otherwise,
        } => {
            visit_row_deps(then, program, index);
            visit_row_deps(otherwise, program, index);
            index.row_deps.contains(cond)
                || index.row_deps.contains(&then.result)
                || index.row_deps.contains(&otherwise.result)
        }
        Op::Fold {
            list,
            init,
            acc,
            elem,
            step,
        } => fold_row_dependent((*list, *init), (*acc, *elem), step, program, index),
        Op::Match { table, scrutinees } => match_row_dependent(*table, scrutinees, program, index),
    }
}

fn fold_row_dependent<'a>(
    (list, init): (ValueId, ValueId),
    (acc, elem): (ValueId, ValueId),
    step: &'a Block,
    program: &'a CoreProgram,
    index: &mut LawValueIndex<'a>,
) -> bool {
    if index.row_deps.contains(&list) {
        index.row_deps.insert(elem);
    }
    if index.row_deps.contains(&init) {
        index.row_deps.insert(acc);
    }
    visit_row_deps(step, program, index);
    if index.row_deps.contains(&step.result) && index.row_deps.insert(acc) {
        visit_row_deps(step, program, index);
    }
    index.row_deps.contains(&list)
        || index.row_deps.contains(&init)
        || index.row_deps.contains(&step.result)
}

fn match_row_dependent<'a>(
    table: TableId,
    scrutinees: &[ValueId],
    program: &'a CoreProgram,
    index: &mut LawValueIndex<'a>,
) -> bool {
    let mut dep = scrutinees.iter().any(|id| index.row_deps.contains(id));
    if let Some(spec) = program.tables.get(table) {
        for arm in spec.arms.iter() {
            if let Some(guard) = &arm.guard {
                visit_row_deps(guard, program, index);
                dep |= index.is_row_dep(guard.result);
            }
            visit_row_deps(&arm.body, program, index);
            dep |= index.is_row_dep(arm.body.result);
        }
    }
    dep
}

fn collect_law_value_deps(program: &CoreProgram) -> LawValueIndex<'_> {
    let mut index = LawValueIndex {
        bindings: BTreeMap::new(),
        row_deps: BTreeSet::new(),
    };
    visit_row_deps(&program.body, program, &mut index);
    index
}

/// A malformed wall time refuses the action before any effect. Only validated
/// row-dependent resolutions qualify. Their successful results are civil
/// instants, so the exact difference in nanoseconds always fits a decimal.
pub(crate) fn precondition_calendar_sites(program: &CoreProgram, traps: &[TrapSite]) -> bool {
    if traps.is_empty() {
        return false;
    }
    let index = collect_law_value_deps(program);
    let resolved = |id| {
        index
            .bindings
            .get(id)
            .is_some_and(|b| matches!(b.op, Op::ResolveLocalTimestamp { .. }))
    };
    traps.iter().all(|site| {
        let Some(binding) = index.bindings.get(&site.at) else {
            return false;
        };
        match &binding.op {
            Op::SecondsBetween { from, to } => {
                site.kind == TrapKind::Overflow
                    && resolved(from)
                    && resolved(to)
                    && norn_core::INSTANT_MAX_NANOS
                        .checked_sub(norn_core::INSTANT_MIN_NANOS)
                        .is_some_and(|span| span <= norn_core::MAX_MANTISSA)
            }
            Op::ResolveLocalTimestamp { .. } => {
                index.is_row_dep(site.at)
                    && matches!(
                        site.kind,
                        TrapKind::InvalidLocalTimestamp
                            | TrapKind::InvalidTimezone
                            | TrapKind::AmbiguousLocalTime
                            | TrapKind::NonexistentLocalTime
                            | TrapKind::DateOverflow
                    )
                    && admissible_local_timestamp_trap(&binding.op, site.kind, &index)
            }
            _ => false,
        }
    })
}

pub(super) fn traps_admissible_for_law(
    program: &CoreProgram,
    traps: &[TrapSite],
    setting_by_alias: &BTreeMap<&str, &LawSettingBinding>,
) -> bool {
    let index = collect_law_value_deps(program);
    let congruence = CongruenceClosure::close(program);
    traps.iter().all(|site| {
        let Some(binding) = index.bindings.get(&site.at).copied() else {
            return false;
        };
        match site.kind {
            TrapKind::SettingMissing => matches!(
                &binding.op,
                Op::ReadSetting { key, as_of: None } if setting_by_alias.contains_key(key.as_str())
            ),
            TrapKind::InvalidInterval => admissible_interval_trap(&binding.op, &index, &congruence),
            TrapKind::InvalidLocalTimestamp
            | TrapKind::InvalidTimezone
            | TrapKind::NonexistentLocalTime
            | TrapKind::AmbiguousLocalTime => {
                admissible_local_timestamp_trap(&binding.op, site.kind, &index)
            }
            TrapKind::DateOverflow => match &binding.op {
                Op::ResolveLocalTimestamp { .. } => {
                    admissible_local_timestamp_trap(&binding.op, site.kind, &index)
                }
                Op::AddSeconds { instant, seconds } => {
                    calendar::add_seconds_nonoverflow(*instant, *seconds, program, &index)
                }
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
                | Op::Exists { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
                | Op::Div { .. }
                | Op::DateAddMonths { .. }
                | Op::IntervalsOverlap { .. }
                | Op::StartsWith { .. }
                | Op::Take { .. }
                | Op::Tokens { .. }
                | Op::DaysBetween { .. }
                | Op::SecondsBetween { .. }
                | Op::AddDays { .. }
                | Op::ListConcat { .. }
                | Op::ScaledBinary { .. }
                | Op::Tally { .. }
                | Op::If { .. }
                | Op::Match { .. }
                | Op::Fold { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::Field { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. }
                | Op::ReadSetting { .. } => false,
            },
            TrapKind::Overflow
            | TrapKind::DivByZero
            | TrapKind::UnwrapNone
            | TrapKind::OutOfRange
            | TrapKind::RoundingRequired
            | TrapKind::ListTooLong
            | TrapKind::TextTooLong => false,
        }
    })
}

fn admissible_interval_trap(
    op: &Op,
    index: &LawValueIndex<'_>,
    congruence: &CongruenceClosure,
) -> bool {
    let Op::IntervalsOverlap {
        a_start,
        a_end,
        b_start,
        b_end,
    } = op
    else {
        return false;
    };
    let any_row_dep = index.row_deps.contains(a_start)
        || index.row_deps.contains(a_end)
        || index.row_deps.contains(b_start)
        || index.row_deps.contains(b_end);
    any_row_dep
        && !definitely_equal_value(*a_start, *a_end, &index.bindings, congruence, 0)
        && !definitely_equal_value(*b_start, *b_end, &index.bindings, congruence, 0)
}

fn definitely_equal_value(
    left: ValueId,
    right: ValueId,
    bindings: &BTreeMap<ValueId, &Let>,
    congruence: &CongruenceClosure,
    depth: u8,
) -> bool {
    if left == right || congruence.congruent(left, right) {
        return true;
    }
    if depth >= 8 {
        return false;
    }
    let next = depth.saturating_add(1);
    let (Some(a), Some(b)) = (bindings.get(&left), bindings.get(&right)) else {
        return false;
    };
    match (&a.op, &b.op) {
        (Op::Read { path: pa }, Op::Read { path: pb }) => pa == pb,
        (
            Op::ReadSetting {
                key: ka,
                as_of: None,
            },
            Op::ReadSetting {
                key: kb,
                as_of: None,
            },
        ) => ka == kb,
        (
            Op::Field {
                record: ra,
                field: fa,
            },
            Op::Field {
                record: rb,
                field: fb,
            },
        ) => fa == fb && definitely_equal_value(*ra, *rb, bindings, congruence, next),
        (Op::Unwrap { value: va }, Op::Unwrap { value: vb }) => {
            definitely_equal_value(*va, *vb, bindings, congruence, next)
        }
        (
            Op::AddSeconds {
                instant: ia,
                seconds: sa,
            },
            Op::AddSeconds {
                instant: ib,
                seconds: sb,
            },
        ) => {
            definitely_equal_value(*ia, *ib, bindings, congruence, next)
                && definitely_equal_value(*sa, *sb, bindings, congruence, next)
        }
        (
            Op::ResolveLocalTimestamp {
                local: la,
                zone: za,
                policy: pa,
            },
            Op::ResolveLocalTimestamp {
                local: lb,
                zone: zb,
                policy: pb,
            },
        ) => {
            definitely_equal_value(*la, *lb, bindings, congruence, next)
                && definitely_equal_value(*za, *zb, bindings, congruence, next)
                && definitely_equal_value(*pa, *pb, bindings, congruence, next)
        }
        _ => false,
    }
}

fn const_text<'a>(id: ValueId, bindings: &BTreeMap<ValueId, &'a Let>) -> Option<&'a str> {
    if let Op::Const {
        value: Literal::Text(text) | Literal::Enum(text),
    } = &bindings.get(&id)?.op
    {
        Some(text.as_str())
    } else {
        None
    }
}

fn enum_policy_valid(id: ValueId, bindings: &BTreeMap<ValueId, &Let>) -> bool {
    let Some(binding) = bindings.get(&id) else {
        return true;
    };
    if let CoreType::Enum { values } = &binding.ty {
        values.iter().all(|value| DstPolicy::parse(value).is_ok())
    } else {
        true
    }
}

fn admissible_local_timestamp_trap(op: &Op, kind: TrapKind, index: &LawValueIndex<'_>) -> bool {
    let Op::ResolveLocalTimestamp {
        local,
        zone,
        policy,
    } = op
    else {
        return false;
    };
    if !enum_policy_valid(*policy, &index.bindings) {
        return false;
    }
    let static_local = const_text(*local, &index.bindings);
    let static_zone = const_text(*zone, &index.bindings);
    let static_policy = const_text(*policy, &index.bindings);
    if static_local.is_some_and(|text| validate_local_timestamp(text).is_err())
        || static_zone.is_some_and(|text| validate_timezone(text).is_err())
    {
        return false;
    }
    let parsed_policy = if let Some(text) = static_policy {
        let Ok(parsed) = DstPolicy::parse(text) else {
            return false;
        };
        Some(parsed)
    } else {
        None
    };
    if let (Some(l), Some(z)) = (static_local, static_zone) {
        if let Some(p) = parsed_policy {
            return resolve_local_timestamp(l, z, p).is_ok();
        }
        if resolve_local_timestamp(l, z, DstPolicy::Earlier).is_err() {
            return false;
        }
        return match kind {
            TrapKind::InvalidLocalTimestamp => index.row_deps.contains(policy),
            TrapKind::InvalidTimezone | TrapKind::NonexistentLocalTime | TrapKind::DateOverflow => {
                true
            }
            TrapKind::AmbiguousLocalTime => {
                resolve_local_timestamp(l, z, DstPolicy::Reject).is_ok()
                    || index.row_deps.contains(policy)
            }
            TrapKind::Overflow
            | TrapKind::DivByZero
            | TrapKind::UnwrapNone
            | TrapKind::OutOfRange
            | TrapKind::RoundingRequired
            | TrapKind::InvalidInterval
            | TrapKind::ListTooLong
            | TrapKind::TextTooLong
            | TrapKind::SettingMissing => false,
        };
    }
    match kind {
        TrapKind::InvalidLocalTimestamp => {
            (static_local.is_some() || index.row_deps.contains(local))
                && (static_policy.is_some() || index.row_deps.contains(policy))
        }
        TrapKind::InvalidTimezone => static_zone.is_some() || index.row_deps.contains(zone),
        TrapKind::NonexistentLocalTime | TrapKind::DateOverflow => {
            index.row_deps.contains(local) || index.row_deps.contains(zone)
        }
        TrapKind::AmbiguousLocalTime => {
            matches!(parsed_policy, Some(DstPolicy::Earlier | DstPolicy::Later))
                || index.row_deps.contains(local)
                || index.row_deps.contains(zone)
                || index.row_deps.contains(policy)
        }
        TrapKind::Overflow
        | TrapKind::DivByZero
        | TrapKind::UnwrapNone
        | TrapKind::OutOfRange
        | TrapKind::RoundingRequired
        | TrapKind::InvalidInterval
        | TrapKind::ListTooLong
        | TrapKind::TextTooLong
        | TrapKind::SettingMissing => false,
    }
}
