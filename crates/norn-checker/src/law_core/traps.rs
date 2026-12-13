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
use norn_ir::v2::idx::ValueId;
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
        Op::If { .. } | Op::Fold { .. } | Op::Match { .. } => {
            compound_op_row_dependent(op, program, index)
        }
    }
}

fn compound_op_row_dependent<'a>(
    op: &'a Op,
    program: &'a CoreProgram,
    index: &mut LawValueIndex<'a>,
) -> bool {
    match op {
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
        } => {
            if index.row_deps.contains(list) {
                index.row_deps.insert(*elem);
            }
            if index.row_deps.contains(init) {
                index.row_deps.insert(*acc);
            }
            visit_row_deps(step, program, index);
            if index.row_deps.contains(&step.result) && index.row_deps.insert(*acc) {
                visit_row_deps(step, program, index);
            }
            index.row_deps.contains(list)
                || index.row_deps.contains(init)
                || index.row_deps.contains(&step.result)
        }
        Op::Match { table, scrutinees } => {
            let mut dep = scrutinees.iter().any(|id| index.row_deps.contains(id));
            if let Some(spec) = program.tables.get(*table) {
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
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::ReadSetting { .. }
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
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::Tally { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. } => false,
    }
}

fn collect_law_value_deps(program: &CoreProgram) -> LawValueIndex<'_> {
    let mut index = LawValueIndex {
        bindings: BTreeMap::new(),
        row_deps: BTreeSet::new(),
    };
    visit_row_deps(&program.body, program, &mut index);
    index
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

#[cfg(test)]
#[allow(clippy::expect_used, reason = "unit test fixture decoding")]
mod tests {
    use std::collections::BTreeSet;

    use norn_expr::{EntityDefinitions, EnvOptions, ZenTypeEnv};
    use norn_ir::v2::core::CoreProgram;
    use norn_ir::{ObjectTypeDef, RuntimeObject};

    use crate::law_core::{LAW_CORE_BUDGET, admit_law_program, evaluate_runtime_predicate};

    fn shift_prog(prefix: &str, zone: &str, then_sec: i64, else_sec: i64) -> String {
        let (lo, hi) = (then_sec.min(else_sec), then_sec.max(else_sec));
        let (plen, clen, zlen) = (prefix.len(), prefix.len().saturating_add(32), zone.len());
        format!(
            r#"{{"params":[],"body":{{"lets":[{{"id":0,"ty":{{"kind":"text","maxBytes":{plen}}},"op":{{"kind":"const","value":{{"kind":"text","value":"{prefix}"}}}}}},{{"id":1,"ty":{{"kind":"text","maxBytes":65536}},"op":{{"kind":"read","path":{{"alias":"self","property":"local_at"}}}}}},{{"id":2,"ty":{{"kind":"text","maxBytes":32}},"op":{{"kind":"take","text":1,"count":8}}}},{{"id":3,"ty":{{"kind":"text","maxBytes":3}},"op":{{"kind":"const","value":{{"kind":"text","value":":00"}}}}}},{{"id":4,"ty":{{"kind":"text","maxBytes":35}},"op":{{"kind":"bin","fun":"add","lhs":2,"rhs":3}}}},{{"id":5,"ty":{{"kind":"text","maxBytes":32}},"op":{{"kind":"take","text":4,"count":8}}}},{{"id":6,"ty":{{"kind":"text","maxBytes":{clen}}},"op":{{"kind":"bin","fun":"add","lhs":0,"rhs":5}}}},{{"id":7,"ty":{{"kind":"text","maxBytes":{zlen}}},"op":{{"kind":"const","value":{{"kind":"text","value":"{zone}"}}}}}},{{"id":8,"ty":{{"kind":"text","maxBytes":6}},"op":{{"kind":"const","value":{{"kind":"text","value":"reject"}}}}}},{{"id":9,"ty":{{"kind":"instant"}},"op":{{"kind":"resolve-local-timestamp","local":6,"zone":7,"policy":8}}}},{{"id":10,"ty":{{"kind":"text","maxBytes":65536}},"op":{{"kind":"read","path":{{"alias":"self","property":"end_local"}}}}}},{{"id":11,"ty":{{"kind":"text","maxBytes":32}},"op":{{"kind":"take","text":10,"count":8}}}},{{"id":12,"ty":{{"kind":"text","maxBytes":35}},"op":{{"kind":"bin","fun":"add","lhs":11,"rhs":3}}}},{{"id":13,"ty":{{"kind":"text","maxBytes":32}},"op":{{"kind":"take","text":12,"count":8}}}},{{"id":14,"ty":{{"kind":"text","maxBytes":{clen}}},"op":{{"kind":"bin","fun":"add","lhs":0,"rhs":13}}}},{{"id":15,"ty":{{"kind":"instant"}},"op":{{"kind":"resolve-local-timestamp","local":14,"zone":7,"policy":8}}}},{{"id":16,"ty":{{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"}},"op":{{"kind":"read","path":{{"alias":"self","property":"n"}}}}}},{{"id":17,"ty":{{"kind":"int","lo":1,"hi":1}},"op":{{"kind":"const","value":{{"kind":"int","value":1}}}}}},{{"id":18,"ty":{{"kind":"bool"}},"op":{{"kind":"bin","fun":"eq","lhs":16,"rhs":17}}}},{{"id":19,"ty":{{"kind":"int","lo":{lo},"hi":{hi}}},"op":{{"kind":"if","cond":18,"then":{{"lets":[{{"id":20,"ty":{{"kind":"int","lo":{then_sec},"hi":{then_sec}}},"op":{{"kind":"const","value":{{"kind":"int","value":{then_sec}}}}}}}],"result":20}},"otherwise":{{"lets":[{{"id":21,"ty":{{"kind":"int","lo":{else_sec},"hi":{else_sec}}},"op":{{"kind":"const","value":{{"kind":"int","value":{else_sec}}}}}}}],"result":21}}}}}},{{"id":22,"ty":{{"kind":"instant"}},"op":{{"kind":"add-seconds","instant":15,"seconds":19}}}},{{"id":23,"ty":{{"kind":"bool"}},"op":{{"kind":"bin","fun":"lt","lhs":9,"rhs":22}}}}],"result":23}}}}"#
        )
    }

    #[test]
    fn row_dependent_overlap_calendar_and_policy_admission_matrix_fails_closed() {
        let objects = [serde_json::from_str::<ObjectTypeDef>(
            r#"{"name":"test.Window","properties":[{"id":"a_s","type":{"kind":"timestamp","timezone":"utc"}},{"id":"a_e","type":{"kind":"timestamp","timezone":"utc"}},{"id":"b_s","type":{"kind":"timestamp","timezone":"utc"}},{"id":"b_e","type":{"kind":"timestamp","timezone":"utc"}},{"id":"local_at","type":{"kind":"text"}},{"id":"end_local","type":{"kind":"text"}},{"id":"tz","type":{"kind":"text"}},{"id":"dst_policy","type":{"kind":"enum","values":[{"value":"reject"},{"value":"earlier"},{"value":"later"}]}},{"id":"status","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}},{"id":"d","type":{"kind":"date"}},{"id":"d2","type":{"kind":"date"}},{"id":"n","type":{"kind":"integer"}}]}"#,
        )
        .expect("object")];
        let defs = EntityDefinitions {
            object_types: &objects,
            ..EntityDefinitions::default()
        };
        let env = ZenTypeEnv::from_artifact_set_for_checking(
            &defs,
            &BTreeSet::new(),
            EnvOptions::default(),
        )
        .expect("env");
        let prog = |raw: &str| serde_json::from_str::<CoreProgram>(raw).expect("core program");
        let overlap = r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_s"}}},{"id":1,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_e"}}},{"id":2,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"b_s"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"b_e"}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"intervals-overlap","aStart":0,"aEnd":1,"bStart":2,"bEnd":3}}],"result":4}}"#;
        let dormant_policy = r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"n"}}},{"id":1,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"bool"},"op":{"kind":"if","cond":2,"then":{"lets":[{"id":4,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":5,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"const","value":{"kind":"text","value":"America/New_York"}}},{"id":6,"ty":{"kind":"enum","values":["earlier","later","reject"]},"op":{"kind":"read","path":{"alias":"self","property":"dst_policy"}}},{"id":7,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":4,"zone":5,"policy":6}},{"id":8,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_e"}}},{"id":9,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":7,"rhs":8}}],"result":9},"otherwise":{"lets":[{"id":10,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":10}}}],"result":3}}"#;
        let valid_local_window = r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":1,"ty":{"kind":"int","lo":0,"hi":65536},"op":{"kind":"un","fun":"len","arg":0}},{"id":2,"ty":{"kind":"int","lo":5,"hi":5},"op":{"kind":"const","value":{"kind":"int","value":5}}},{"id":3,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":1,"rhs":2}},{"id":4,"ty":{"kind":"int","lo":8,"hi":8},"op":{"kind":"const","value":{"kind":"int","value":8}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":1,"rhs":4}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":3,"rhs":5}},{"id":7,"ty":{"kind":"bool"},"op":{"kind":"if","cond":6,"then":{"lets":[{"id":8,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"end_local"}}},{"id":9,"ty":{"kind":"int","lo":0,"hi":65536},"op":{"kind":"un","fun":"len","arg":8}},{"id":10,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":9,"rhs":2}},{"id":11,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":9,"rhs":4}},{"id":12,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":10,"rhs":11}},{"id":13,"ty":{"kind":"bool"},"op":{"kind":"if","cond":12,"then":{"lets":[{"id":14,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"n"}}},{"id":15,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":16,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":14,"rhs":15}},{"id":17,"ty":{"kind":"int","lo":1,"hi":1},"op":{"kind":"const","value":{"kind":"int","value":1}}},{"id":18,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":14,"rhs":17}},{"id":19,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":16,"rhs":18}},{"id":20,"ty":{"kind":"bool"},"op":{"kind":"if","cond":19,"then":{"lets":[{"id":21,"ty":{"kind":"text","maxBytes":11},"op":{"kind":"const","value":{"kind":"text","value":"2026-01-01T"}}},{"id":22,"ty":{"kind":"text","maxBytes":32},"op":{"kind":"take","text":0,"count":8}},{"id":23,"ty":{"kind":"text","maxBytes":3},"op":{"kind":"const","value":{"kind":"text","value":":00"}}},{"id":24,"ty":{"kind":"text","maxBytes":35},"op":{"kind":"bin","fun":"add","lhs":22,"rhs":23}},{"id":25,"ty":{"kind":"text","maxBytes":32},"op":{"kind":"take","text":24,"count":8}},{"id":26,"ty":{"kind":"text","maxBytes":43},"op":{"kind":"bin","fun":"add","lhs":21,"rhs":25}},{"id":27,"ty":{"kind":"text","maxBytes":3},"op":{"kind":"const","value":{"kind":"text","value":"UTC"}}},{"id":28,"ty":{"kind":"text","maxBytes":6},"op":{"kind":"const","value":{"kind":"text","value":"reject"}}},{"id":29,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":26,"zone":27,"policy":28}},{"id":30,"ty":{"kind":"text","maxBytes":32},"op":{"kind":"take","text":8,"count":8}},{"id":31,"ty":{"kind":"text","maxBytes":35},"op":{"kind":"bin","fun":"add","lhs":30,"rhs":23}},{"id":32,"ty":{"kind":"text","maxBytes":32},"op":{"kind":"take","text":31,"count":8}},{"id":33,"ty":{"kind":"text","maxBytes":43},"op":{"kind":"bin","fun":"add","lhs":21,"rhs":32}},{"id":34,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":33,"zone":27,"policy":28}},{"id":35,"ty":{"kind":"int","lo":0,"hi":86400},"op":{"kind":"if","cond":18,"then":{"lets":[{"id":36,"ty":{"kind":"int","lo":86400,"hi":86400},"op":{"kind":"const","value":{"kind":"int","value":86400}}}],"result":36},"otherwise":{"lets":[{"id":37,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}}],"result":37}}},{"id":38,"ty":{"kind":"instant"},"op":{"kind":"add-seconds","instant":34,"seconds":35}},{"id":39,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":29,"rhs":38}}],"result":39},"otherwise":{"lets":[{"id":40,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":40}}}],"result":20},"otherwise":{"lets":[{"id":41,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":41}}}],"result":13},"otherwise":{"lets":[{"id":42,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":42}}}],"result":7}}"#;
        for (name, raw, admitted) in [
            ("valid overlap", overlap.to_owned(), true),
            ("degenerate endpoints", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_s"}}},{"id":1,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_s"}}},{"id":2,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"b_s"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"b_e"}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"intervals-overlap","aStart":0,"aEnd":1,"bStart":2,"bEnd":3}}],"result":4}}"#.to_owned(), false),
            ("mixed overflow trap", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_s"}}},{"id":1,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_e"}}},{"id":2,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"b_s"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"b_e"}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"intervals-overlap","aStart":0,"aEnd":1,"bStart":2,"bEnd":3}},{"id":5,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"n"}}},{"id":6,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"bin","fun":"add","lhs":5,"rhs":5}},{"id":7,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":6,"rhs":5}},{"id":8,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":4,"rhs":7}}],"result":8}}"#.to_owned(), false),
            ("dst_policy typed enum", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":1,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"const","value":{"kind":"text","value":"America/New_York"}}},{"id":2,"ty":{"kind":"enum","values":["earlier","later","reject"]},"op":{"kind":"read","path":{"alias":"self","property":"dst_policy"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":0,"zone":1,"policy":2}},{"id":4,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_e"}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":3,"rhs":4}}],"result":5}}"#.to_owned(), true),
            ("dst_policy as text refused", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":1,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"const","value":{"kind":"text","value":"America/New_York"}}},{"id":2,"ty":{"kind":"text","maxBytes":16},"op":{"kind":"read","path":{"alias":"self","property":"dst_policy"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":0,"zone":1,"policy":2}},{"id":4,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_e"}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":3,"rhs":4}}],"result":5}}"#.to_owned(), false),
            ("valid policy lit", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":1,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"const","value":{"kind":"text","value":"America/New_York"}}},{"id":2,"ty":{"kind":"text","maxBytes":16},"op":{"kind":"const","value":{"kind":"text","value":"reject"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":0,"zone":1,"policy":2}},{"id":4,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_e"}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":3,"rhs":4}}],"result":5}}"#.to_owned(), true),
            ("invalid policy lit", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":1,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"const","value":{"kind":"text","value":"America/New_York"}}},{"id":2,"ty":{"kind":"text","maxBytes":16},"op":{"kind":"const","value":{"kind":"text","value":"shift"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":0,"zone":1,"policy":2}},{"id":4,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_e"}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":3,"rhs":4}}],"result":5}}"#.to_owned(), false),
            ("invalid static timezone", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":1,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"const","value":{"kind":"text","value":"Mars/Olympus"}}},{"id":2,"ty":{"kind":"text","maxBytes":16},"op":{"kind":"const","value":{"kind":"text","value":"reject"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":0,"zone":1,"policy":2}},{"id":4,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_e"}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":3,"rhs":4}}],"result":5}}"#.to_owned(), false),
            ("unrelated enum as text", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":16},"op":{"kind":"read","path":{"alias":"self","property":"status"}}},{"id":1,"ty":{"kind":"text","maxBytes":16},"op":{"kind":"const","value":{"kind":"text","value":"open"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}"#.to_owned(), false),
            ("unrelated enum as policy", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":1,"ty":{"kind":"text","maxBytes":64},"op":{"kind":"const","value":{"kind":"text","value":"America/New_York"}}},{"id":2,"ty":{"kind":"enum","values":["closed","open"]},"op":{"kind":"read","path":{"alias":"self","property":"status"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":0,"zone":1,"policy":2}},{"id":4,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_e"}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":3,"rhs":4}}],"result":5}}"#.to_owned(), false),
            ("unbounded add_days", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"date"},"op":{"kind":"read","path":{"alias":"self","property":"d"}}},{"id":1,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"n"}}},{"id":2,"ty":{"kind":"date"},"op":{"kind":"add-days","date":0,"days":1}},{"id":3,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":2,"rhs":0}}],"result":3}}"#.to_owned(), false),
            ("dormant dst_policy", dormant_policy.to_owned(), true),
            ("valid_local_window", valid_local_window.to_owned(), true),
            ("split date prefix", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":10},"op":{"kind":"const","value":{"kind":"text","value":"2026-01-01"}}},{"id":1,"ty":{"kind":"text","maxBytes":1},"op":{"kind":"const","value":{"kind":"text","value":"T"}}},{"id":2,"ty":{"kind":"text","maxBytes":11},"op":{"kind":"bin","fun":"add","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":4,"ty":{"kind":"text","maxBytes":32},"op":{"kind":"take","text":3,"count":8}},{"id":5,"ty":{"kind":"text","maxBytes":43},"op":{"kind":"bin","fun":"add","lhs":2,"rhs":4}},{"id":6,"ty":{"kind":"text","maxBytes":3},"op":{"kind":"const","value":{"kind":"text","value":"UTC"}}},{"id":7,"ty":{"kind":"text","maxBytes":6},"op":{"kind":"const","value":{"kind":"text","value":"reject"}}},{"id":8,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":5,"zone":6,"policy":7}},{"id":9,"ty":{"kind":"int","lo":86400,"hi":86400},"op":{"kind":"const","value":{"kind":"int","value":86400}}},{"id":10,"ty":{"kind":"instant"},"op":{"kind":"add-seconds","instant":8,"seconds":9}},{"id":11,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":8,"rhs":10}}],"result":11}}"#.to_owned(), true),
            ("9999-12-30 +86400 ok", shift_prog("9999-12-30T", "UTC", 86_400, 0), true),
            ("0001-01-02 -86400 ok", shift_prog("0001-01-02T", "UTC", -86_400, 0), true),
            ("9999-12-30 +86401 err", shift_prog("9999-12-30T", "UTC", 86_401, 0), false),
            ("9999-12-31 +86400 err", shift_prog("9999-12-31T", "UTC", 86_400, 0), false),
            ("0001-01-01 -1 err", shift_prog("0001-01-01T", "UTC", -1, 0), false),
            ("non-UTC zone err", shift_prog("2026-01-01T", "America/New_York", 86_400, 0), false),
            ("invalid prefix err", shift_prog("2026-02-29T", "UTC", 86_400, 0), false),
            ("unproven read offset", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":11},"op":{"kind":"const","value":{"kind":"text","value":"2026-01-01T"}}},{"id":1,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":2,"ty":{"kind":"text","maxBytes":32},"op":{"kind":"take","text":1,"count":8}},{"id":3,"ty":{"kind":"text","maxBytes":43},"op":{"kind":"bin","fun":"add","lhs":0,"rhs":2}},{"id":4,"ty":{"kind":"text","maxBytes":3},"op":{"kind":"const","value":{"kind":"text","value":"UTC"}}},{"id":5,"ty":{"kind":"text","maxBytes":6},"op":{"kind":"const","value":{"kind":"text","value":"reject"}}},{"id":6,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":3,"zone":4,"policy":5}},{"id":7,"ty":{"kind":"int","lo":0,"hi":86400},"op":{"kind":"read","path":{"alias":"self","property":"n"}}},{"id":8,"ty":{"kind":"instant"},"op":{"kind":"add-seconds","instant":6,"seconds":7}},{"id":9,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":6,"rhs":8}}],"result":9}}"#.to_owned(), false),
            ("partial unproven if", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":11},"op":{"kind":"const","value":{"kind":"text","value":"2026-01-01T"}}},{"id":1,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":2,"ty":{"kind":"text","maxBytes":32},"op":{"kind":"take","text":1,"count":8}},{"id":3,"ty":{"kind":"text","maxBytes":43},"op":{"kind":"bin","fun":"add","lhs":0,"rhs":2}},{"id":4,"ty":{"kind":"text","maxBytes":3},"op":{"kind":"const","value":{"kind":"text","value":"UTC"}}},{"id":5,"ty":{"kind":"text","maxBytes":6},"op":{"kind":"const","value":{"kind":"text","value":"reject"}}},{"id":6,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":3,"zone":4,"policy":5}},{"id":7,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"n"}}},{"id":8,"ty":{"kind":"int","lo":1,"hi":1},"op":{"kind":"const","value":{"kind":"int","value":1}}},{"id":9,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":7,"rhs":8}},{"id":10,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"if","cond":9,"then":{"lets":[{"id":11,"ty":{"kind":"int","lo":86400,"hi":86400},"op":{"kind":"const","value":{"kind":"int","value":86400}}}],"result":11},"otherwise":{"lets":[],"result":7}}},{"id":12,"ty":{"kind":"instant"},"op":{"kind":"add-seconds","instant":6,"seconds":10}},{"id":13,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":6,"rhs":12}}],"result":13}}"#.to_owned(), false),
            ("row instant shift", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a_s"}}},{"id":1,"ty":{"kind":"int","lo":86400,"hi":86400},"op":{"kind":"const","value":{"kind":"int","value":86400}}},{"id":2,"ty":{"kind":"instant"},"op":{"kind":"add-seconds","instant":0,"seconds":1}},{"id":3,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":0,"rhs":2}}],"result":3}}"#.to_owned(), false),
            ("dynamic local shift", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":1,"ty":{"kind":"text","maxBytes":3},"op":{"kind":"const","value":{"kind":"text","value":"UTC"}}},{"id":2,"ty":{"kind":"text","maxBytes":6},"op":{"kind":"const","value":{"kind":"text","value":"reject"}}},{"id":3,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":0,"zone":1,"policy":2}},{"id":4,"ty":{"kind":"int","lo":86400,"hi":86400},"op":{"kind":"const","value":{"kind":"int","value":86400}}},{"id":5,"ty":{"kind":"instant"},"op":{"kind":"add-seconds","instant":3,"seconds":4}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":3,"rhs":5}}],"result":6}}"#.to_owned(), false),
            ("dynamic middle prefix", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":5},"op":{"kind":"const","value":{"kind":"text","value":"2026-"}}},{"id":1,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"local_at"}}},{"id":2,"ty":{"kind":"text","maxBytes":8},"op":{"kind":"take","text":1,"count":2}},{"id":3,"ty":{"kind":"text","maxBytes":13},"op":{"kind":"bin","fun":"add","lhs":0,"rhs":2}},{"id":4,"ty":{"kind":"text","maxBytes":12},"op":{"kind":"const","value":{"kind":"text","value":"-01T00:00:00"}}},{"id":5,"ty":{"kind":"text","maxBytes":25},"op":{"kind":"bin","fun":"add","lhs":3,"rhs":4}},{"id":6,"ty":{"kind":"text","maxBytes":3},"op":{"kind":"const","value":{"kind":"text","value":"UTC"}}},{"id":7,"ty":{"kind":"text","maxBytes":6},"op":{"kind":"const","value":{"kind":"text","value":"reject"}}},{"id":8,"ty":{"kind":"instant"},"op":{"kind":"resolve-local-timestamp","local":5,"zone":6,"policy":7}},{"id":9,"ty":{"kind":"int","lo":86400,"hi":86400},"op":{"kind":"const","value":{"kind":"int","value":86400}}},{"id":10,"ty":{"kind":"instant"},"op":{"kind":"add-seconds","instant":8,"seconds":9}},{"id":11,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":8,"rhs":10}}],"result":11}}"#.to_owned(), false),
            ("addDays(d,30) full", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"date"},"op":{"kind":"read","path":{"alias":"self","property":"d"}}},{"id":1,"ty":{"kind":"int","lo":30,"hi":30},"op":{"kind":"const","value":{"kind":"int","value":30}}},{"id":2,"ty":{"kind":"date"},"op":{"kind":"add-days","date":0,"days":1}},{"id":3,"ty":{"kind":"date"},"op":{"kind":"read","path":{"alias":"self","property":"d2"}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":2,"rhs":3}}],"result":4}}"#.to_owned(), false),
            ("daysBetween<=30 ok", r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"date"},"op":{"kind":"read","path":{"alias":"self","property":"d"}}},{"id":1,"ty":{"kind":"date"},"op":{"kind":"read","path":{"alias":"self","property":"d2"}}},{"id":2,"ty":{"kind":"int","lo":-3652058,"hi":3652058},"op":{"kind":"days-between","from":0,"to":1}},{"id":3,"ty":{"kind":"int","lo":30,"hi":30},"op":{"kind":"const","value":{"kind":"int","value":30}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":2,"rhs":3}}],"result":4}}"#.to_owned(), true),
        ] {
            let ok = admit_law_program(&prog(&raw), &env, "test.Window", &[], false).is_ok();
            assert_eq!(ok, admitted, "{name}");
        }
        let eval_row = |core: &CoreProgram, raw_row: &str| {
            let row: RuntimeObject = serde_json::from_str(raw_row).expect("row");
            let mut work = LAW_CORE_BUDGET;
            evaluate_runtime_predicate(core, &row, &mut work).ok()
        };
        let dp = prog(dormant_policy);
        let op = prog(overlap);
        let wp = prog(valid_local_window);
        assert!(crate::lifecycle_guard::admit(&wp).is_err());
        let d_row = |p| {
            format!(
                r#"{{"n":0,"local_at":"2026-06-15T09:00:00","dst_policy":"{p}","a_e":"2026-06-15T21:00:00Z"}}"#
            )
        };
        let o_row = |[a, b, c, d]: [u8; 4]| {
            format!(
                r#"{{"a_s":"2025-03-09T{a}:00:00Z","a_e":"2025-03-09T{b}:00:00Z","b_s":"2025-03-09T{c}:00:00Z","b_e":"2025-03-09T{d}:00:00Z"}}"#
            )
        };
        let w_row = |s, e, n| format!(r#"{{"local_at":"{s}","end_local":"{e}","n":{n}}}"#);
        for (core, row, expected) in [
            (&dp, d_row("reject"), Some(true)),
            (&dp, d_row("shift"), None),
            (&op, o_row([14, 16, 15, 17]), Some(true)),
            (&op, o_row([14, 15, 15, 16]), Some(false)),
            (&op, o_row([16, 14, 15, 17]), None),
            (&wp, w_row("09:00", "17:00", 0), Some(true)),
            (&wp, w_row("22:00", "06:00", 1), Some(true)),
            (&wp, w_row("17:00", "09:00", 0), Some(false)),
            (&wp, w_row("9:00", "17:00", 0), Some(false)),
            (&wp, w_row("99:99", "17:00", 0), None),
        ] {
            assert_eq!(eval_row(core, &row), expected, "{row}");
        }
    }
}
