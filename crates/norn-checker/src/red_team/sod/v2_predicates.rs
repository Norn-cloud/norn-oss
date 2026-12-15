//! Straight-line v2 guard predicate recognizers for `RED-TEAM-1` `SoD`.
//!
//! Used by prior-approval and term-immutability analysis to prove:
//! - two bindings' fields are forced equal (`refuseIf(a.x != b.y)`), and
//! - a binding's enum property is forced into a specific state set
//!   (`refuseIf(a.status != "approved")`).

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, CoreEnv};
use norn_ir::ActionRoot;
use norn_ir::v2::core::{BinOp, Let, Literal, Op, ReadSource, RulePayloadV3, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use crate::ifc::v2::admission::ProgramFacts;

use super::super::{v2_json_array, v2_json_get, v2_json_str};
use super::v2_creators::{
    MAX_GUARD_BINDINGS, ParsedBindings, decode_v3_rule, is_pure_v2_action, parse_v2_bindings,
    v2_core_env,
};
use super::v2_guard::is_allowed_guard_op;

/// Returns `true` when pure v2 `action` has an unconditional straight-line
/// `refuseIf` precondition refusing `left_binding.left_prop != right_binding.right_prop`,
/// proving equality holds whenever `action` commits.
pub(super) fn v2_refuses_binding_field_ne(
    action: &ActionRoot,
    left_binding: &str,
    left_prop: &str,
    right_binding: &str,
    right_prop: &str,
) -> bool {
    let Some(v2_action) = is_pure_v2_action(action) else {
        return false;
    };
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        return false;
    }
    let env = v2_core_env(&parsed);
    for guard in v2_json_array(v2_action, "preconditions") {
        if v2_json_str(guard, "refusal").is_none_or(str::is_empty) {
            continue;
        }
        let Some(rule) = v2_json_get(guard, "rule").and_then(decode_v3_rule) else {
            continue;
        };
        if !straight_line_guard_is_sound(&rule, &parsed, &env) {
            continue;
        }
        let lets: BTreeMap<ValueId, &Let> = rule
            .program
            .body
            .lets
            .iter()
            .map(|entry| (entry.id, entry))
            .collect();
        if refuses_on_field_ne(
            &lets,
            rule.program.body.result,
            true,
            (left_binding, left_prop),
            (right_binding, right_prop),
            &mut BTreeSet::new(),
        ) {
            return true;
        }
    }
    false
}

/// Returns the intersection of enum states that pure v2 `action`'s sound
/// `refuseIf` preconditions admit for `binding.property`.
pub(super) fn v2_required_enum_states(
    action: &ActionRoot,
    binding: &str,
    property: &str,
) -> Option<BTreeSet<String>> {
    let v2_action = is_pure_v2_action(action)?;
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        return None;
    }
    let env = v2_core_env(&parsed);
    let mut allowed: Option<BTreeSet<String>> = None;
    for guard in v2_json_array(v2_action, "preconditions") {
        if v2_json_str(guard, "refusal").is_none_or(str::is_empty) {
            continue;
        }
        let Some(rule) = v2_json_get(guard, "rule").and_then(decode_v3_rule) else {
            continue;
        };
        if !straight_line_guard_is_sound(&rule, &parsed, &env) {
            continue;
        }
        let lets: BTreeMap<ValueId, &Let> = rule
            .program
            .body
            .lets
            .iter()
            .map(|entry| (entry.id, entry))
            .collect();
        if let Some(states) = admitted_enum_states(
            &lets,
            rule.program.body.result,
            true,
            binding,
            property,
            &mut BTreeSet::new(),
        ) {
            allowed = Some(match allowed {
                Some(prev) => prev.intersection(&states).cloned().collect(),
                None => states,
            });
        }
    }
    allowed
}

/// Returns `true` when `rule` writes `binding.property + k` for positive `k`
/// (a strictly monotone integer cycle/version bump on a reopen action).
pub(super) fn is_strictly_incrementing_int_write(
    rule: &RulePayloadV3,
    binding: &str,
    property: &str,
) -> bool {
    if !matches!(rule.output, CoreType::Int(_))
        || !rule.program.tables.is_empty()
        || rule.program.body.lets.len() > MAX_GUARD_BINDINGS
    {
        return false;
    }
    let lets: BTreeMap<ValueId, &Let> = rule
        .program
        .body
        .lets
        .iter()
        .map(|entry| (entry.id, entry))
        .collect();
    let Some(res) = lets.get(&rule.program.body.result).copied() else {
        return false;
    };
    let Op::Bin {
        fun: BinOp::Add,
        lhs,
        rhs,
    } = &res.op
    else {
        return false;
    };
    let (Some(left), Some(right)) = (lets.get(lhs).copied(), lets.get(rhs).copied()) else {
        return false;
    };
    let is_pos_const = |entry: &Let| {
        matches!(
            &entry.op,
            Op::Const {
                value: Literal::Int(n)
            } if *n > 0
        )
    };
    (is_direct_read(left, binding, property) && is_pos_const(right))
        || (is_direct_read(right, binding, property) && is_pos_const(left))
}

fn straight_line_guard_is_sound(
    rule: &RulePayloadV3,
    parsed: &ParsedBindings,
    env: &CoreEnv,
) -> bool {
    if rule.output != CoreType::Bool
        || !rule.program.tables.is_empty()
        || rule.program.body.lets.len() > MAX_GUARD_BINDINGS
    {
        return false;
    }
    let ops_ok = rule
        .program
        .body
        .lets
        .iter()
        .all(|entry| is_allowed_guard_op(&entry.op));
    let slice_aligned = rule.slice.iter().all(|entry| {
        parsed
            .by_name
            .get(&entry.name)
            .is_none_or(|binding| entry.object_type.as_str() == binding.object_type)
    });
    if !ops_ok || !slice_aligned {
        return false;
    }
    let Ok(facts) = ProgramFacts::admit_rule(rule, env) else {
        return false;
    };
    let admitted = facts.admitted();
    let prefetch = &admitted.footprints().prefetch;
    facts.total()
        && *admitted.range() == Abs::Bool
        && admitted.settings().is_empty()
        && prefetch.whole_aliases.is_empty()
        && prefetch.link_hops.is_empty()
        && prefetch.by_source.iter().all(|(source, footprint)| {
            *source == ReadSource::Snapshot
                && footprint.exists.is_empty()
                && footprint.reads.iter().all(|path| path.hops.is_empty())
        })
}

fn is_direct_read(entry: &Let, binding: &str, prop: &str) -> bool {
    matches!(
        &entry.op,
        Op::Read { path }
            if path.alias == binding && path.hops.is_empty() && path.property.as_str() == prop
    )
}

fn refuses_on_field_ne(
    lets: &BTreeMap<ValueId, &Let>,
    value_id: ValueId,
    refuse_when_true: bool,
    left_target: (&str, &str),
    right_target: (&str, &str),
    visited: &mut BTreeSet<(ValueId, bool)>,
) -> bool {
    if !visited.insert((value_id, refuse_when_true)) {
        return false;
    }
    let Some(entry) = lets.get(&value_id).copied() else {
        return false;
    };
    let pair_matches = |lhs: ValueId, rhs: ValueId| -> bool {
        let (Some(l), Some(r)) = (lets.get(&lhs).copied(), lets.get(&rhs).copied()) else {
            return false;
        };
        (is_direct_read(l, left_target.0, left_target.1)
            && is_direct_read(r, right_target.0, right_target.1))
            || (is_direct_read(l, right_target.0, right_target.1)
                && is_direct_read(r, left_target.0, left_target.1))
    };
    if let Op::Bin { fun, lhs, rhs } = &entry.op {
        if *fun == BinOp::Ne && refuse_when_true {
            return pair_matches(*lhs, *rhs);
        }
        if *fun == BinOp::Eq && !refuse_when_true {
            return pair_matches(*lhs, *rhs);
        }
        if *fun == BinOp::Or && refuse_when_true {
            return refuses_on_field_ne(lets, *lhs, true, left_target, right_target, visited)
                || refuses_on_field_ne(lets, *rhs, true, left_target, right_target, visited);
        }
        if *fun == BinOp::And && !refuse_when_true {
            return refuses_on_field_ne(lets, *lhs, false, left_target, right_target, visited)
                || refuses_on_field_ne(lets, *rhs, false, left_target, right_target, visited);
        }
        return false;
    }
    if let Op::Un {
        fun: UnOp::Not,
        arg,
    } = &entry.op
    {
        return refuses_on_field_ne(
            lets,
            *arg,
            !refuse_when_true,
            left_target,
            right_target,
            visited,
        );
    }
    false
}

fn admitted_enum_states(
    lets: &BTreeMap<ValueId, &Let>,
    value_id: ValueId,
    refuse_when_true: bool,
    binding: &str,
    property: &str,
    visited: &mut BTreeSet<(ValueId, bool)>,
) -> Option<BTreeSet<String>> {
    if !visited.insert((value_id, refuse_when_true)) {
        return None;
    }
    let entry = lets.get(&value_id).copied()?;
    let enum_const = |id: ValueId| -> Option<&str> {
        if let Op::Const {
            value: Literal::Enum(state),
        } = &lets.get(&id)?.op
        {
            Some(state.as_str())
        } else {
            None
        }
    };
    let single_state = |lhs: ValueId, rhs: ValueId| -> Option<BTreeSet<String>> {
        let (l, r) = (lets.get(&lhs).copied()?, lets.get(&rhs).copied()?);
        let state = if is_direct_read(l, binding, property) {
            enum_const(rhs)?
        } else if is_direct_read(r, binding, property) {
            enum_const(lhs)?
        } else {
            return None;
        };
        Some(BTreeSet::from([state.to_owned()]))
    };
    if let Op::Bin { fun, lhs, rhs } = &entry.op {
        if *fun == BinOp::Ne && refuse_when_true {
            return single_state(*lhs, *rhs);
        }
        if *fun == BinOp::Eq && !refuse_when_true {
            return single_state(*lhs, *rhs);
        }
        if *fun == BinOp::And && refuse_when_true {
            let mut left = admitted_enum_states(lets, *lhs, true, binding, property, visited)?;
            let right = admitted_enum_states(lets, *rhs, true, binding, property, visited)?;
            left.extend(right);
            return Some(left);
        }
        if *fun == BinOp::Or && !refuse_when_true {
            let mut left = admitted_enum_states(lets, *lhs, false, binding, property, visited)?;
            let right = admitted_enum_states(lets, *rhs, false, binding, property, visited)?;
            left.extend(right);
            return Some(left);
        }
        if *fun == BinOp::Or && refuse_when_true {
            let left = admitted_enum_states(lets, *lhs, true, binding, property, visited);
            let right = admitted_enum_states(lets, *rhs, true, binding, property, visited);
            return match (left, right) {
                (Some(l), Some(r)) => Some(l.intersection(&r).cloned().collect()),
                (Some(s), None) | (None, Some(s)) => Some(s),
                (None, None) => None,
            };
        }
        return None;
    }
    if let Op::Un {
        fun: UnOp::Not,
        arg,
    } = &entry.op
    {
        return admitted_enum_states(lets, *arg, !refuse_when_true, binding, property, visited);
    }
    None
}
