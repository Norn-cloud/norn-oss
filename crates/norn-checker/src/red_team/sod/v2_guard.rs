#![doc = " Narrow, sound v2 action-guard separation-of-duties (`SoD`) recognition."]
#![doc = ""]
#![doc = " Credits an unconditional typed actor-equality refusal in a pure v2 action"]
#![doc = " guard (`norn.v2/1.0.0`) only when:"]
#![doc = ""]
#![doc = " 1. **Exact host identity**: `__norn_actor_id` is declared as a text"]
#![doc = "    `systemParams` entry, is absent from `inputSchema`, and is read directly"]
#![doc = "    as `Op::Param` without transformation."]
#![doc = " 2. **Binding and object alignment**: every non-produce binding writing the"]
#![doc = "    transitioned lifecycle property is declared in `contract.bindings` for"]
#![doc = "    the target object type, aligns with `write.objectType`, and is directly"]
#![doc = "    guarded via a zero-hop `Op::Read` on that exact binding against a"]
#![doc = "    property proven immutable by [`super::v2_creators::analyze_v2_creators`]."]
#![doc = " 3. **Unconditional typed refusal**: the guard decodes as a `RulePayloadV3`,"]
#![doc = "    admits as a total, straight-line Boolean core program over direct"]
#![doc = "    snapshot reads with no settings or branches, and evaluates to `true`"]
#![doc = "    whenever `binding.<creator_prop> == __norn_actor_id`."]

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, CoreEnv};
use norn_ir::v2::core::{BinOp, CoreProgram, Let, Op, ReadSource, RulePayloadV3, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ActionRoot, JsonValue};

use crate::ifc::v2::admission::ProgramFacts;

use super::super::{
    ExtractedSet, action_v2_ext, effective_object_lifecycles, v2_json_array, v2_json_get,
    v2_json_str, v2_written_enum_state,
};
use super::v2_creators::{
    HOST_ACTOR_PARAM, MAX_GUARD_BINDINGS, ParsedBindings, V2BindingMode, decode_v3_rule,
    host_actor_system_param_type, is_exact_host_actor_let, is_pure_v2_action, parse_v2_bindings,
    v2_core_env,
};

struct GuardCtx<'a> {
    program: &'a CoreProgram,
    lets: BTreeMap<ValueId, &'a Let>,
    sys_ty: &'a CoreType,
}

struct GuardTarget<'a> {
    binding: &'a str,
    trusted_props: &'a BTreeSet<String>,
}

type TransitionBindings = BTreeMap<(String, String, String), BTreeSet<String>>;

#[doc = " Returns `(object_type, lifecycle_prop, transition_id)` tuples for which"]
#[doc = " pure v2 `action` unconditionally refuses `binding.<creator> == __norn_actor_id`"]
#[doc = " on every binding that performs the transition."]
pub(super) fn v2_guarded_sod_transitions(
    set: &ExtractedSet,
    action: &ActionRoot,
    immutable_creator_props: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<(String, String, String)> {
    let Some(v2_action) = is_pure_v2_action(action) else {
        return BTreeSet::new();
    };
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        return BTreeSet::new();
    }
    let sys_ty = host_actor_system_param_type(v2_action);
    let Some(unaligned_lifecycles) = collect_state_transition_lifecycles(action, v2_action) else {
        return BTreeSet::new();
    };
    let (transition_bindings, unaligned_transitions) =
        extract_transition_bindings(set, action, v2_action, &parsed);
    if transition_bindings.is_empty() {
        return BTreeSet::new();
    }
    let guarded_bindings = collect_guarded_bindings(
        action,
        v2_action,
        &parsed,
        sys_ty.as_ref(),
        immutable_creator_props,
    );
    let mut out = BTreeSet::new();
    for (key, req_bindings) in transition_bindings {
        if BTreeSet::contains(&unaligned_lifecycles, &(key.0.clone(), key.1.clone()))
            || BTreeSet::contains(&unaligned_transitions, &key)
            || req_bindings.is_empty()
        {
            continue;
        }
        if req_bindings
            .iter()
            .all(|binding| BTreeSet::contains(&guarded_bindings, binding))
        {
            out.insert(key);
        }
    }
    out
}

fn collect_state_transition_lifecycles(
    action: &ActionRoot,
    v2_action: &JsonValue,
) -> Option<BTreeSet<(String, String)>> {
    let mut out = BTreeSet::new();
    for container in [Some(v2_action), action_v2_ext(action)]
        .into_iter()
        .flatten()
    {
        for tr in v2_json_array(container, "stateTransitions") {
            let object_type =
                v2_json_str(tr, "objectType").or_else(|| v2_json_str(tr, "objectKind"))?;
            let property = v2_json_str(tr, "lifecycle")
                .or_else(|| v2_json_str(tr, "property"))
                .unwrap_or("status");
            out.insert((object_type.to_owned(), property.to_owned()));
        }
    }
    Some(out)
}

fn extract_transition_bindings(
    set: &ExtractedSet,
    action: &ActionRoot,
    v2_action: &JsonValue,
    parsed: &ParsedBindings,
) -> (TransitionBindings, BTreeSet<(String, String, String)>) {
    let action_local = action
        .action_id
        .rsplit_once('.')
        .map_or(action.action_id.as_str(), |(_, local)| local);
    let mut transition_bindings: TransitionBindings = BTreeMap::new();
    let mut unaligned = BTreeSet::new();
    for write in v2_json_array(v2_action, "writes") {
        inspect_transition_write(
            set,
            action_local,
            parsed,
            write,
            &mut transition_bindings,
            &mut unaligned,
        );
    }
    (transition_bindings, unaligned)
}

fn inspect_transition_write(
    set: &ExtractedSet,
    action_local: &str,
    parsed: &ParsedBindings,
    write: &JsonValue,
    transition_bindings: &mut TransitionBindings,
    unaligned: &mut BTreeSet<(String, String, String)>,
) {
    let binding_name = v2_json_str(write, "binding");
    let write_obj = v2_json_str(write, "objectType");
    let property = v2_json_str(write, "property");
    let binding_info = binding_name.and_then(|name| parsed.by_name.get(name));
    if let Some(binding) = binding_info
        && binding.mode == V2BindingMode::Produce
    {
        if let Some(obj) = write_obj
            && obj != binding.object_type
        {
            mark_unaligned_transitions(set, obj, property, unaligned);
        }
        return;
    }
    let aligned = if let (Some(name), Some(binding), Some(obj), Some(prop)) =
        (binding_name, binding_info, write_obj, property)
        && obj == binding.object_type
    {
        Some((name, obj, prop))
    } else {
        None
    };
    let Some((binding_name, object_type, property)) = aligned else {
        if let Some(binding) = binding_info {
            mark_unaligned_transitions(set, &binding.object_type, property, unaligned);
        }
        if let Some(obj) = write_obj {
            mark_unaligned_transitions(set, obj, property, unaligned);
        }
        return;
    };
    let target_state = v2_json_get(write, "rule").and_then(v2_written_enum_state);
    for tr_id in
        matching_lifecycle_transitions(set, object_type, property, target_state, action_local)
    {
        transition_bindings
            .entry((object_type.to_owned(), property.to_owned(), tr_id))
            .or_default()
            .insert(binding_name.to_owned());
    }
}

fn mark_unaligned_transitions(
    set: &ExtractedSet,
    object_type: &str,
    property: Option<&str>,
    unaligned: &mut BTreeSet<(String, String, String)>,
) {
    let Some(ty) = set.object_types.get(object_type) else {
        return;
    };
    for lc in effective_object_lifecycles(set, ty) {
        if property.is_none_or(|prop| lc.property.as_str() == prop) {
            for tr in &lc.transitions {
                unaligned.insert((
                    object_type.to_owned(),
                    lc.property.as_str().to_owned(),
                    tr.id.as_str().to_owned(),
                ));
            }
        }
    }
}

pub(super) fn matching_lifecycle_transitions(
    set: &ExtractedSet,
    object_type: &str,
    property: &str,
    target_state: Option<&str>,
    action_local: &str,
) -> Vec<String> {
    let Some(ty) = set.object_types.get(object_type) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for lc in effective_object_lifecycles(set, ty) {
        if lc.property.as_str() != property {
            continue;
        }
        let mut exact = None;
        let mut fallback = Vec::new();
        for tr in &lc.transitions {
            if target_state.is_none_or(|state| tr.to == state) {
                if tr.id.as_str() == action_local && exact.is_none() {
                    exact = Some(tr.id.as_str());
                }
                fallback.push(tr.id.as_str());
            }
        }
        if let Some(tr_id) = exact {
            out.push(tr_id.to_owned());
        } else {
            out.extend(fallback.into_iter().map(str::to_owned));
        }
    }
    out
}

#[doc = " Returns every non-produce binding of pure v2 `action` that is"]
#[doc = " unconditionally guarded against self-ratification by either a sound"]
#[doc = " `refuseIf` actor-equality precondition or a verified v2 `makerChecker`"]
#[doc = " clause on an immutable host-stamped creator property."]
pub(super) fn v2_guarded_bindings_for_action(
    action: &ActionRoot,
    immutable_creator_props: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let Some(v2_action) = is_pure_v2_action(action) else {
        return BTreeSet::new();
    };
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        return BTreeSet::new();
    }
    let mut guarded = collect_maker_checker_bindings(action, &parsed, immutable_creator_props);
    if let Some(sys_ty) = host_actor_system_param_type(v2_action) {
        guarded.extend(collect_precondition_guarded_bindings(
            v2_action,
            &parsed,
            &sys_ty,
            immutable_creator_props,
        ));
    }
    guarded
}

#[doc = " Returns `true` when `action` attempts a v2 actor comparison or `makerChecker`"]
#[doc = " on a non-produce binding of `object_type` (even if soundness failed)."]
pub(super) fn v2_attempted_actor_guard(action: &ActionRoot, object_type: &str) -> bool {
    let Some(v2_action) = is_pure_v2_action(action) else {
        return false;
    };
    let parsed = parse_v2_bindings(v2_action);
    if let Some(ext) = action_v2_ext(action)
        && v2_json_array(ext, "makerChecker").iter().any(|mc| {
            v2_json_str(mc, "binding")
                .and_then(|name| parsed.by_name.get(name))
                .is_some_and(|b| b.mode != V2BindingMode::Produce && b.object_type == object_type)
        })
    {
        return true;
    }
    let Some(sys_ty) = host_actor_system_param_type(v2_action) else {
        return false;
    };
    v2_json_array(v2_action, "preconditions")
        .iter()
        .filter_map(|g| v2_json_get(g, "rule").and_then(decode_v3_rule))
        .any(|rule| {
            rule.params.get(HOST_ACTOR_PARAM) == Some(&sys_ty)
                && rule.program.body.lets.iter().any(|entry| {
                    matches!(
                        &entry.op,
                        Op::Read { path }
                            if path.hops.is_empty()
                                && parsed.by_name.get(&path.alias).is_some_and(|b| {
                                    b.mode != V2BindingMode::Produce
                                        && b.object_type == object_type
                                })
                    )
                })
        })
}

fn collect_guarded_bindings(
    action: &ActionRoot,
    v2_action: &JsonValue,
    parsed: &ParsedBindings,
    sys_ty: Option<&CoreType>,
    immutable_creator_props: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let mut guarded = collect_maker_checker_bindings(action, parsed, immutable_creator_props);
    if let Some(sys_ty) = sys_ty {
        guarded.extend(collect_precondition_guarded_bindings(
            v2_action,
            parsed,
            sys_ty,
            immutable_creator_props,
        ));
    }
    guarded
}

fn collect_maker_checker_bindings(
    action: &ActionRoot,
    parsed: &ParsedBindings,
    immutable_creator_props: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let mut guarded = BTreeSet::new();
    let Some(ext) = action_v2_ext(action) else {
        return guarded;
    };
    for mc in v2_json_array(ext, "makerChecker") {
        let (Some(name), Some(field)) = (
            v2_json_str(mc, "binding"),
            v2_json_str(mc, "requesterField"),
        ) else {
            continue;
        };
        let Some(binding) = parsed.by_name.get(name) else {
            continue;
        };
        if binding.mode == V2BindingMode::Produce {
            continue;
        }
        if immutable_creator_props
            .get(&binding.object_type)
            .is_some_and(|props| BTreeSet::contains(props, field))
        {
            guarded.insert(name.to_owned());
        }
    }
    guarded
}

fn collect_precondition_guarded_bindings(
    v2_action: &JsonValue,
    parsed: &ParsedBindings,
    sys_ty: &CoreType,
    immutable_creator_props: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let env = v2_core_env(parsed);
    let mut guarded = BTreeSet::new();
    for guard in v2_json_array(v2_action, "preconditions") {
        if v2_json_str(guard, "refusal").is_none_or(str::is_empty) {
            continue;
        }
        let Some(rule) = v2_json_get(guard, "rule").and_then(decode_v3_rule) else {
            continue;
        };
        if !guard_rule_is_sound(&rule, parsed, &env, sys_ty) {
            continue;
        }
        let ctx = GuardCtx {
            program: &rule.program,
            lets: rule
                .program
                .body
                .lets
                .iter()
                .map(|entry| (entry.id, entry))
                .collect(),
            sys_ty,
        };
        for (name, binding) in &parsed.by_name {
            if binding.mode == V2BindingMode::Produce {
                continue;
            }
            let Some(trusted_props) = immutable_creator_props.get(&binding.object_type) else {
                continue;
            };
            let target = GuardTarget {
                binding: name.as_str(),
                trusted_props,
            };
            if refuses_on_actor_eq(
                &ctx,
                rule.program.body.result,
                true,
                &target,
                &mut BTreeSet::new(),
            ) {
                guarded.insert(name.clone());
            }
        }
    }
    guarded
}

fn guard_rule_shape_ok(rule: &RulePayloadV3, parsed: &ParsedBindings, sys_ty: &CoreType) -> bool {
    if rule.output != CoreType::Bool
        || rule.params.get(HOST_ACTOR_PARAM) != Some(sys_ty)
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
    ops_ok && slice_aligned
}

fn guard_rule_is_sound(
    rule: &RulePayloadV3,
    parsed: &ParsedBindings,
    env: &CoreEnv,
    sys_ty: &CoreType,
) -> bool {
    if !guard_rule_shape_ok(rule, parsed, sys_ty) {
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

pub(super) fn is_allowed_guard_op(op: &Op) -> bool {
    match op {
        Op::Const { .. } | Op::Param { .. } | Op::Un { .. } | Op::Bin { .. } => true,
        Op::Read { path } => path.hops.is_empty(),
        Op::Exists { .. }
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
    }
}

fn is_direct_binding_creator_read(entry: &Let, target: &GuardTarget<'_>) -> bool {
    let Op::Read { path } = &entry.op else {
        return false;
    };
    path.alias == target.binding
        && path.hops.is_empty()
        && target.trusted_props.contains(path.property.as_str())
        && matches!(entry.ty, CoreType::Text { .. })
}

fn is_actor_creator_pair(
    ctx: &GuardCtx<'_>,
    lhs: ValueId,
    rhs: ValueId,
    target: &GuardTarget<'_>,
) -> bool {
    let (Some(left), Some(right)) = (ctx.lets.get(&lhs).copied(), ctx.lets.get(&rhs).copied())
    else {
        return false;
    };
    (is_exact_host_actor_let(ctx.program, ctx.sys_ty, left)
        && is_direct_binding_creator_read(right, target))
        || (is_direct_binding_creator_read(left, target)
            && is_exact_host_actor_let(ctx.program, ctx.sys_ty, right))
}

fn refuses_on_actor_eq(
    ctx: &GuardCtx<'_>,
    value_id: ValueId,
    refuse_when_true: bool,
    target: &GuardTarget<'_>,
    visited: &mut BTreeSet<(ValueId, bool)>,
) -> bool {
    if !visited.insert((value_id, refuse_when_true)) {
        return false;
    }
    let Some(entry) = ctx.lets.get(&value_id).copied() else {
        return false;
    };
    match &entry.op {
        Op::Bin {
            fun: BinOp::Eq,
            lhs,
            rhs,
        } if refuse_when_true => is_actor_creator_pair(ctx, *lhs, *rhs, target),
        Op::Bin {
            fun: BinOp::Ne,
            lhs,
            rhs,
        } if !refuse_when_true => is_actor_creator_pair(ctx, *lhs, *rhs, target),
        Op::Bin {
            fun: BinOp::Or,
            lhs,
            rhs,
        } if refuse_when_true => {
            refuses_on_actor_eq(ctx, *lhs, true, target, visited)
                || refuses_on_actor_eq(ctx, *rhs, true, target, visited)
        }
        Op::Bin {
            fun: BinOp::And,
            lhs,
            rhs,
        } if !refuse_when_true => {
            refuses_on_actor_eq(ctx, *lhs, false, target, visited)
                || refuses_on_actor_eq(ctx, *rhs, false, target, visited)
        }
        Op::Un {
            fun: UnOp::Not,
            arg,
        } => refuses_on_actor_eq(ctx, *arg, !refuse_when_true, target, visited),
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
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::v2::core::Param;
    use norn_ir::v2::idx::Idx;
    use norn_testkit::hegel::generators as gs;

    #[test]
    fn only_a_matching_creator_comparison_that_refuses_equality_is_credited() {
        crate::hegel(128, |tc| {
            let [reverse, equality, same_binding, trusted, host, negate] =
                std::array::from_fn(|_| tc.draw(gs::booleans()));
            let ty = CoreType::Text { max_bytes: 256 };
            let mut program = CoreProgram::direct_read("item", "creator", ty.clone());
            let name = if host { HOST_ACTOR_PARAM } else { "input" }.to_owned();
            let input = Param {
                name,
                ty: ty.clone(),
            };
            let param = program.params.push(input).expect("one parameter");
            let mut bind = |slot, ty, op| {
                let id = ValueId::from_raw(slot);
                program.body.lets.push(Let { id, ty, op });
                id
            };
            let field = program.body.result;
            let actor = bind(1, ty.clone(), Op::Param { param });
            let (lhs, rhs) = if reverse {
                (actor, field)
            } else {
                (field, actor)
            };
            let fun = if equality { BinOp::Eq } else { BinOp::Ne };
            let arg = bind(2, CoreType::Bool, Op::Bin { fun, lhs, rhs });
            program.body.result = if negate {
                let fun = UnOp::Not;
                bind(3, CoreType::Bool, Op::Un { fun, arg })
            } else {
                arg
            };
            let ctx = GuardCtx {
                program: &program,
                lets: program.body.lets.iter().map(|b| (b.id, b)).collect(),
                sys_ty: &ty,
            };
            let property = if trusted { "creator" } else { "editor" };
            let target = GuardTarget {
                binding: if same_binding { "item" } else { "other" },
                trusted_props: &BTreeSet::from([property.to_owned()]),
            };
            let mut seen = BTreeSet::new();
            let result = program.body.result;
            assert_eq!(
                refuses_on_actor_eq(&ctx, result, true, &target, &mut seen),
                host && same_binding && trusted && (equality != negate)
            );
        });
    }
}
