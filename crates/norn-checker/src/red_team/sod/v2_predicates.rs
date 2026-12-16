#![doc = " Straight-line v2 guard predicate recognizers for `RED-TEAM-1` `SoD`."]
#![doc = ""]
#![doc = " Used by prior-approval and term-immutability analysis to prove:"]
#![doc = " - two bindings' fields are forced equal (`refuseIf(a.x != b.y)`), and"]
#![doc = " - a binding's enum property is forced into a specific state set"]
#![doc = "   (`refuseIf(a.status != \"approved\")`)."]

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, CoreEnv};
use norn_ir::v2::core::{BinOp, Let, Literal, Op, ReadPath, ReadSource, RulePayloadV3, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ActionRoot, JsonValue, PropertyId};

use crate::ifc::v2::admission::ProgramFacts;

use super::super::{v2_json_array, v2_json_get, v2_json_str};
use super::v2_creators::{
    MAX_GUARD_BINDINGS, ParsedBindings, V2BindingMode, decode_v3_rule, is_pure_v2_action,
    parse_v2_bindings, v2_core_env,
};
use super::v2_guard::is_allowed_guard_op;

#[doc = " Returns `true` when pure v2 `action` has an unconditional straight-line"]
#[doc = " `refuseIf` precondition refusing `left_binding.left_prop != right_binding.right_prop`,"]
#[doc = " proving equality holds whenever `action` commits."]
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

#[doc = " Returns the intersection of enum states that pure v2 `action`'s sound"]
#[doc = " `refuseIf` preconditions admit for `binding.property`."]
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

#[doc = " Returns `true` when `rule` is an admitted straight-line write computing"]
#[doc = " `binding.property + k` for positive `k` (a strictly monotone integer"]
#[doc = " cycle/version bump on a reopen action)."]
pub(super) fn is_strictly_incrementing_int_write(
    rule: &RulePayloadV3,
    parsed: &ParsedBindings,
    env: &CoreEnv,
    binding: &str,
    property: &str,
) -> bool {
    if !matches!(rule.output, CoreType::Int(_))
        || !rule.program.tables.is_empty()
        || rule.program.body.lets.len() > MAX_GUARD_BINDINGS
        || !parsed
            .by_name
            .get(binding)
            .is_some_and(|b| b.mode != V2BindingMode::Produce)
    {
        return false;
    }
    let slice_aligned = rule.slice.iter().all(|entry| {
        parsed.by_name.get(&entry.name).is_none_or(|b| {
            b.mode != V2BindingMode::Produce && entry.object_type.as_str() == b.object_type
        })
    });
    if !slice_aligned {
        return false;
    }
    let Ok(facts) = ProgramFacts::admit_rule(rule, env) else {
        return false;
    };
    let admitted = facts.admitted();
    let prefetch = &admitted.footprints().prefetch;
    if facts.over_budget()
        || !admitted.settings().is_empty()
        || !prefetch.whole_aliases.is_empty()
        || !prefetch.link_hops.is_empty()
        || !prefetch.by_source.iter().all(|(source, footprint)| {
            *source == ReadSource::Snapshot
                && footprint.exists.is_empty()
                && footprint.reads.iter().all(|path| path.hops.is_empty())
        })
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
    let is_int_read = |entry: &Let| {
        is_direct_read(entry, binding, property) && matches!(entry.ty, CoreType::Int(_))
    };
    let is_pos_const = |entry: &Let| {
        matches!(
            &entry.op,
            Op::Const {
                value: Literal::Int(n)
            } if *n > 0
        )
    };
    (is_int_read(left) && is_pos_const(right)) || (is_int_read(right) && is_pos_const(left))
}

#[doc = " Result of checking whether a v2 action's preconditions on `binding.lc_prop`"]
#[doc = " widen execution when entering `target_state` from `from_states`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatusWidening {
    NoWidening,
    DemonstratedWidening,
    Unproven,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuardOutcome {
    Refused,
    Admitted,
    Unknown,
}

impl GuardOutcome {
    const fn merge(self, next: Self) -> Self {
        match (self, next) {
            (Self::Refused, Self::Refused | Self::Admitted | Self::Unknown)
            | (Self::Admitted | Self::Unknown, Self::Refused) => Self::Refused,
            (Self::Unknown, Self::Admitted | Self::Unknown) | (Self::Admitted, Self::Unknown) => {
                Self::Unknown
            }
            (Self::Admitted, Self::Admitted) => Self::Admitted,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KleeneVal<'a> {
    Bool(bool),
    Enum(&'a str),
    Unknown,
}

#[doc = " Checks whether pure v2 `v2_action`'s preconditions on `binding.lc_prop`"]
#[doc = " admit `target_state` while refusing or potentially refusing any `from_state`."]
#[doc = " Fails closed with [`StatusWidening::Unproven`] whenever a precondition"]
#[doc = " referencing `binding.lc_prop` cannot be proven non-widening."]
pub(super) fn v2_binding_status_widening(
    v2_action: &JsonValue,
    parsed: &ParsedBindings,
    binding: &str,
    lc_prop: &str,
    from_states: &BTreeSet<String>,
    target_state: &str,
) -> StatusWidening {
    let env = v2_core_env(parsed);
    let read_target = ReadPath {
        alias: binding.to_owned(),
        hops: Vec::new(),
        property: PropertyId(lc_prop.to_owned()),
    };
    let mut reads_lc = false;
    let mut target_outcome = GuardOutcome::Admitted;
    let mut from_outcomes: BTreeMap<&str, GuardOutcome> = from_states
        .iter()
        .map(|s| (s.as_str(), GuardOutcome::Admitted))
        .collect();
    for guard in v2_json_array(v2_action, "preconditions") {
        let Some(rule) = v2_json_get(guard, "rule").and_then(decode_v3_rule) else {
            return StatusWidening::Unproven;
        };
        let paths = rule.program.read_paths();
        if !BTreeSet::contains(&paths, &read_target) {
            continue;
        }
        reads_lc = true;
        if v2_json_str(guard, "refusal").is_none_or(str::is_empty)
            || !straight_line_guard_is_sound(&rule, parsed, &env)
        {
            return StatusWidening::Unproven;
        }
        target_outcome = target_outcome.merge(eval_refusal_for_enum_state(
            &rule,
            binding,
            lc_prop,
            target_state,
        ));
        for (from, slot) in &mut from_outcomes {
            *slot = slot.merge(eval_refusal_for_enum_state(&rule, binding, lc_prop, from));
        }
    }
    if !reads_lc || target_outcome == GuardOutcome::Refused {
        return StatusWidening::NoWidening;
    }
    if from_outcomes
        .values()
        .any(|outcome| *outcome == GuardOutcome::Refused)
    {
        return StatusWidening::DemonstratedWidening;
    }
    if target_outcome == GuardOutcome::Admitted
        && from_outcomes
            .values()
            .all(|outcome| *outcome == GuardOutcome::Admitted)
    {
        StatusWidening::NoWidening
    } else {
        StatusWidening::Unproven
    }
}

fn eval_refusal_for_enum_state(
    rule: &RulePayloadV3,
    binding: &str,
    lc_prop: &str,
    state: &str,
) -> GuardOutcome {
    let mut vals: BTreeMap<ValueId, KleeneVal<'_>> = BTreeMap::new();
    for entry in &rule.program.body.lets {
        let val = eval_kleene_let(entry, &vals, binding, lc_prop, state);
        vals.insert(entry.id, val);
    }
    match vals.get(&rule.program.body.result).copied() {
        Some(KleeneVal::Bool(true)) => GuardOutcome::Refused,
        Some(KleeneVal::Bool(false)) => GuardOutcome::Admitted,
        Some(KleeneVal::Enum(_) | KleeneVal::Unknown) | None => GuardOutcome::Unknown,
    }
}

fn eval_kleene_let<'a>(
    entry: &'a Let,
    vals: &BTreeMap<ValueId, KleeneVal<'a>>,
    binding: &str,
    lc_prop: &str,
    state: &'a str,
) -> KleeneVal<'a> {
    if is_direct_read(entry, binding, lc_prop) {
        return KleeneVal::Enum(state);
    }
    if let Op::Const { value } = &entry.op {
        if let Literal::Enum(lit) = value {
            return KleeneVal::Enum(lit.as_str());
        }
        if let Literal::Bool(b) = value {
            return KleeneVal::Bool(*b);
        }
        return KleeneVal::Unknown;
    }
    if let Op::Un {
        fun: UnOp::Not,
        arg,
    } = &entry.op
    {
        return match vals.get(arg).copied() {
            Some(KleeneVal::Bool(b)) => KleeneVal::Bool(!b),
            Some(KleeneVal::Enum(_) | KleeneVal::Unknown) | None => KleeneVal::Unknown,
        };
    }
    if let Op::Bin { fun, lhs, rhs } = &entry.op {
        let left = vals.get(lhs).copied().unwrap_or(KleeneVal::Unknown);
        let right = vals.get(rhs).copied().unwrap_or(KleeneVal::Unknown);
        return eval_kleene_bin(*fun, left, right);
    }
    KleeneVal::Unknown
}

fn eval_kleene_bin<'a>(fun: BinOp, left: KleeneVal<'a>, right: KleeneVal<'a>) -> KleeneVal<'a> {
    if fun == BinOp::Eq {
        return match (left, right) {
            (KleeneVal::Enum(a), KleeneVal::Enum(b)) => KleeneVal::Bool(a == b),
            (KleeneVal::Bool(a), KleeneVal::Bool(b)) => KleeneVal::Bool(a == b),
            (
                KleeneVal::Enum(_) | KleeneVal::Bool(_) | KleeneVal::Unknown,
                KleeneVal::Enum(_) | KleeneVal::Bool(_) | KleeneVal::Unknown,
            ) => KleeneVal::Unknown,
        };
    }
    if fun == BinOp::Ne {
        return match (left, right) {
            (KleeneVal::Enum(a), KleeneVal::Enum(b)) => KleeneVal::Bool(a != b),
            (KleeneVal::Bool(a), KleeneVal::Bool(b)) => KleeneVal::Bool(a != b),
            (
                KleeneVal::Enum(_) | KleeneVal::Bool(_) | KleeneVal::Unknown,
                KleeneVal::Enum(_) | KleeneVal::Bool(_) | KleeneVal::Unknown,
            ) => KleeneVal::Unknown,
        };
    }
    if fun == BinOp::And {
        return match (left, right) {
            (KleeneVal::Bool(true), KleeneVal::Bool(true)) => KleeneVal::Bool(true),
            (
                KleeneVal::Bool(false),
                KleeneVal::Bool(_) | KleeneVal::Enum(_) | KleeneVal::Unknown,
            )
            | (
                KleeneVal::Bool(true) | KleeneVal::Enum(_) | KleeneVal::Unknown,
                KleeneVal::Bool(false),
            ) => KleeneVal::Bool(false),
            (
                KleeneVal::Bool(true) | KleeneVal::Enum(_) | KleeneVal::Unknown,
                KleeneVal::Bool(true) | KleeneVal::Enum(_) | KleeneVal::Unknown,
            ) => KleeneVal::Unknown,
        };
    }
    if fun == BinOp::Or {
        return match (left, right) {
            (KleeneVal::Bool(false), KleeneVal::Bool(false)) => KleeneVal::Bool(false),
            (
                KleeneVal::Bool(true),
                KleeneVal::Bool(_) | KleeneVal::Enum(_) | KleeneVal::Unknown,
            )
            | (
                KleeneVal::Bool(false) | KleeneVal::Enum(_) | KleeneVal::Unknown,
                KleeneVal::Bool(true),
            ) => KleeneVal::Bool(true),
            (
                KleeneVal::Bool(false) | KleeneVal::Enum(_) | KleeneVal::Unknown,
                KleeneVal::Bool(false) | KleeneVal::Enum(_) | KleeneVal::Unknown,
            ) => KleeneVal::Unknown,
        };
    }
    KleeneVal::Unknown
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
