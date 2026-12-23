use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Let, Literal, Op, RulePayloadV3, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ActionRoot, ArtifactEnvelope, JsonValue, Lifecycle, LifecycleOutcome, PropertyType, Transition,
    WriteChange,
};

use super::super::{
    ExtractedSet, action_v2_commands, action_v2_decl, action_v2_ext, effective_object_properties,
    v2_json_array, v2_json_get, v2_json_str, v2_written_enum_state,
};
use super::host_stamps::{self, StampedWrites};

const MAX_GUARD_LETS: usize = 256;
const MAX_EVAL_DEPTH: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusVal<'a> {
    Enum(&'a str),
    Bool(bool),
}

fn bindings(decl: &JsonValue) -> &[JsonValue] {
    v2_json_get(decl, "contract").map_or_default(|c| v2_json_array(c, "bindings"))
}

fn matches_binding(write: &JsonValue, binding: &JsonValue, property: &str) -> bool {
    v2_json_str(binding, "name").is_some_and(|id| v2_json_str(write, "binding") == Some(id))
        && v2_json_str(write, "property") == Some(property)
        && v2_json_str(write, "objectType") == v2_json_str(binding, "objectType")
}

fn eval_status_bin<'a>(
    fun: BinOp,
    left: StatusVal<'a>,
    right: StatusVal<'a>,
) -> Option<StatusVal<'a>> {
    match fun {
        BinOp::Eq | BinOp::Ne => {
            let eq = match (left, right) {
                (StatusVal::Enum(a), StatusVal::Enum(b)) => a == b,
                (StatusVal::Bool(a), StatusVal::Bool(b)) => a == b,
                (StatusVal::Enum(_), StatusVal::Bool(_))
                | (StatusVal::Bool(_), StatusVal::Enum(_)) => return None,
            };
            Some(StatusVal::Bool(if fun == BinOp::Eq { eq } else { !eq }))
        }
        BinOp::And | BinOp::Or => match (left, right) {
            (StatusVal::Bool(a), StatusVal::Bool(b)) => {
                Some(StatusVal::Bool(if fun == BinOp::And {
                    a && b
                } else {
                    a || b
                }))
            }
            (StatusVal::Enum(_), StatusVal::Enum(_) | StatusVal::Bool(_))
            | (StatusVal::Bool(_), StatusVal::Enum(_)) => None,
        },
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Min
        | BinOp::Max
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Gt
        | BinOp::Ge => None,
    }
}

struct StatusEvalCtx<'a, 'b> {
    lets: &'b BTreeMap<ValueId, &'a Let>,
    binding: &'b str,
    property: &'b str,
    state: &'a str,
}

fn eval_status_expr<'a>(
    ctx: &StatusEvalCtx<'a, '_>,
    id: ValueId,
    depth: usize,
    memo: &mut BTreeMap<ValueId, StatusVal<'a>>,
) -> Option<StatusVal<'a>> {
    if depth > MAX_EVAL_DEPTH {
        return None;
    }
    if let Some(&cached) = memo.get(&id) {
        return Some(cached);
    }
    let next_depth = depth.saturating_add(1);
    let entry = ctx.lets.get(&id).copied()?;
    let val = match &entry.op {
        Op::Read { path }
            if path.alias == ctx.binding
                && path.hops.is_empty()
                && path.property.0 == ctx.property =>
        {
            Some(StatusVal::Enum(ctx.state))
        }
        Op::Const {
            value: Literal::Enum(value),
        } => Some(StatusVal::Enum(value.as_str())),
        Op::Const {
            value: Literal::Bool(value),
        } => Some(StatusVal::Bool(*value)),
        Op::Un {
            fun: UnOp::Not,
            arg,
        } => match eval_status_expr(ctx, *arg, next_depth, memo)? {
            StatusVal::Bool(value) => Some(StatusVal::Bool(!value)),
            StatusVal::Enum(_) => None,
        },
        Op::Bin { fun, lhs, rhs } => {
            let left = eval_status_expr(ctx, *lhs, next_depth, memo)?;
            let right = eval_status_expr(ctx, *rhs, next_depth, memo)?;
            eval_status_bin(*fun, left, right)
        }
        Op::Read { .. }
        | Op::Const {
            value:
                Literal::Int(_)
                | Literal::Decimal(_)
                | Literal::Text(_)
                | Literal::Date(_)
                | Literal::None,
        }
        | Op::Un {
            fun: UnOp::Neg | UnOp::Abs | UnOp::IsSome | UnOp::Len | UnOp::Trim,
            ..
        }
        | Op::Param { .. }
        | Op::Exists { .. }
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
        | Op::ListQuery { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => None,
    }?;
    memo.insert(id, val);
    Some(val)
}

fn guard_admitted_states(
    rule: &RulePayloadV3,
    binding: &str,
    binding_type: &str,
    property: &str,
    all_states: &BTreeSet<String>,
) -> Option<BTreeSet<String>> {
    if rule.output != CoreType::Bool
        || !rule.program.tables.is_empty()
        || rule.program.body.lets.len() > MAX_GUARD_LETS
        || !rule.slice.iter().all(|entry| {
            entry.name != binding
                || (entry.object_type.as_str() == binding_type
                    && !entry.optional
                    && !entry.is_list())
        })
    {
        return None;
    }
    let lets: BTreeMap<ValueId, &Let> = rule
        .program
        .body
        .lets
        .iter()
        .map(|entry| (entry.id, entry))
        .collect();
    let mut admitted = BTreeSet::new();
    for state in all_states {
        let ctx = StatusEvalCtx {
            lets: &lets,
            binding,
            property,
            state: state.as_str(),
        };
        let mut memo = BTreeMap::new();
        let StatusVal::Bool(refused) =
            eval_status_expr(&ctx, rule.program.body.result, 0, &mut memo)?
        else {
            return None;
        };
        if !refused {
            admitted.insert(state.clone());
        }
    }
    Some(admitted)
}

fn admitted_status_states(
    decl: &JsonValue,
    binding: &str,
    binding_type: &str,
    property: &str,
    all_states: &BTreeSet<String>,
) -> Option<BTreeSet<String>> {
    let mut admitted: Option<BTreeSet<String>> = None;
    for guard in v2_json_array(decl, "preconditions") {
        if v2_json_str(guard, "refusal").is_none_or(|code| code.trim().is_empty()) {
            continue;
        }
        let Some(rule) =
            v2_json_get(guard, "rule").and_then(|val| val.decode::<RulePayloadV3>().ok())
        else {
            continue;
        };
        let Some(next) = guard_admitted_states(&rule, binding, binding_type, property, all_states)
        else {
            continue;
        };
        admitted = Some(match admitted {
            None => next,
            Some(current) => current.intersection(&next).cloned().collect(),
        });
    }
    admitted
}

pub(super) fn lineage_names<'a>(set: &'a ExtractedSet, kind: &'a str) -> BTreeSet<&'a str> {
    let mut out = BTreeSet::new();
    let mut current = Some(kind);
    while let Some(name) = current {
        if !out.insert(name) {
            break;
        }
        current = set
            .object_types
            .get(name)
            .and_then(|def| def.extends.as_ref().map(norn_ir::ObjectTypeName::as_str))
            .or_else(|| {
                set.entity_v2_extensions
                    .get(name)
                    .and_then(|ext| v2_json_get(ext, "object"))
                    .and_then(|obj| v2_json_str(obj, "extends"))
            });
    }
    out
}

fn lifecycle_states(set: &ExtractedSet, kind: &str, lc: &Lifecycle) -> Option<BTreeSet<String>> {
    let ty = set.object_types.get(kind)?;
    let mut states = BTreeSet::new();
    for prop in effective_object_properties(set, ty) {
        if prop.id == lc.property
            && let PropertyType::Enum { values } = &prop.property_type
        {
            states.extend(values.iter().map(|entry| entry.value.clone()));
        }
    }
    states.extend(lc.initial.iter().cloned());
    states.extend(lc.terminal.iter().cloned());
    states.extend(lc.immutable.iter().cloned());
    states.extend(lc.endings.iter().map(|entry| entry.state.clone()));
    for tr in &lc.transitions {
        states.extend(tr.from.iter().cloned());
        states.insert(tr.to.clone());
    }
    (!states.is_empty()).then_some(states)
}

fn v2_json_opt_array<'a>(obj: &'a JsonValue, key: &str) -> Option<&'a [JsonValue]> {
    match v2_json_get(obj, key) {
        None | Some(JsonValue::Null) => Some(&[]),
        Some(JsonValue::Array(items)) => Some(items.as_slice()),
        Some(
            JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) | JsonValue::Object(_),
        ) => None,
    }
}

fn state_transitions_touch_lineage(obj: &JsonValue, lineage: &BTreeSet<&str>) -> bool {
    v2_json_opt_array(obj, "stateTransitions").is_none_or(|entries| {
        entries.iter().any(|entry| {
            v2_json_str(entry, "objectType")
                .or_else(|| v2_json_str(entry, "objectKind"))
                .is_none_or(|ty| BTreeSet::contains(lineage, ty))
        })
    })
}

fn owned_rows_touches_lineage(obj: &JsonValue, lineage: &BTreeSet<&str>) -> bool {
    v2_json_opt_array(obj, "ownedRows").is_none_or(|entries| {
        entries.iter().any(|entry| {
            v2_json_str(entry, "childType").is_none_or(|ty| BTreeSet::contains(lineage, ty))
        })
    })
}

enum LineageTouch {
    None,
    Opaque,
    Direct { writes_lineage: bool },
}

fn touches_lineage(action: &ActionRoot, lineage: &BTreeSet<&str>) -> LineageTouch {
    let writes = action
        .writes
        .iter()
        .any(|w| BTreeSet::contains(lineage, w.entity_kind.as_str()));
    let touches_effect = action
        .effect_program
        .as_ref()
        .is_some_and(|p| BTreeSet::contains(lineage, p.target().object_kind));
    let v2_decl = action_v2_decl(action);
    let touches_v2 = v2_decl.is_some_and(|decl| {
        v2_json_opt_array(decl, "writes").is_none_or(|v2_writes| {
            bindings(decl).iter().chain(v2_writes).any(|entry| {
                v2_json_str(entry, "objectType").is_none_or(|ty| BTreeSet::contains(lineage, ty))
            })
        })
    });
    let opaque = [v2_decl, action_v2_ext(action)]
        .into_iter()
        .flatten()
        .any(|obj| {
            state_transitions_touch_lineage(obj, lineage)
                || owned_rows_touches_lineage(obj, lineage)
        });
    if opaque {
        LineageTouch::Opaque
    } else if writes || touches_effect || touches_v2 {
        LineageTouch::Direct {
            writes_lineage: writes,
        }
    } else {
        LineageTouch::None
    }
}

fn parse_action_bindings(decl: &JsonValue) -> Option<BTreeMap<&str, (&str, &str)>> {
    let mut map = BTreeMap::new();
    for binding in bindings(decl) {
        let name = v2_json_str(binding, "name")?;
        let obj = v2_json_str(binding, "objectType")?;
        let mode = v2_json_str(binding, "mode")?;
        if map.insert(name, (obj, mode)).is_some() {
            return None;
        }
    }
    Some(map)
}

fn collect_status_writes<'a>(
    decl: &'a JsonValue,
    lineage: &BTreeSet<&str>,
    property: &str,
    binding_map: &BTreeMap<&'a str, (&'a str, &'a str)>,
) -> Option<BTreeMap<&'a str, Vec<&'a str>>> {
    let mut status_writes: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
    for write in v2_json_opt_array(decl, "writes")? {
        let write_obj = v2_json_str(write, "objectType")?;
        let write_prop = v2_json_str(write, "property")?;
        if !BTreeSet::contains(lineage, write_obj) || write_prop != property {
            continue;
        }
        let name = v2_json_str(write, "binding")?;
        let &(binding_obj, _) = binding_map.get(name)?;
        if binding_obj != write_obj {
            return None;
        }
        let to_state = v2_json_get(write, "rule").and_then(v2_written_enum_state)?;
        status_writes.entry(name).or_default().push(to_state);
    }
    Some(status_writes)
}

struct DispatchCtx<'a> {
    lineage: BTreeSet<&'a str>,
    property: &'a str,
    all_states: &'a BTreeSet<String>,
}

fn record_command_seeds(
    ctx: &DispatchCtx<'_>,
    decl: &JsonValue,
    binding_map: &BTreeMap<&str, (&str, &str)>,
    status_writes: &BTreeMap<&str, Vec<&str>>,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let mut matched = false;
    for (&name, &(binding_obj, mode)) in binding_map {
        if !BTreeSet::contains(&ctx.lineage, binding_obj) {
            continue;
        }
        matched = true;
        match status_writes.get(name).map_or(&[][..], Vec::as_slice) {
            [to_state] => {
                seeds.insert((*to_state).to_owned());
            }
            [] => {
                if mode == "produce" {
                    return false;
                }
                let Some(allowed) =
                    admitted_status_states(decl, name, binding_obj, ctx.property, ctx.all_states)
                else {
                    return false;
                };
                if allowed.is_empty() {
                    return false;
                }
                seeds.extend(allowed);
            }
            _ => return false,
        }
    }
    matched
}

fn accept_receipt_writes_status(
    other: &ActionRoot,
    decl: &JsonValue,
    binding_map: &BTreeMap<&str, (&str, &str)>,
    lineage: &BTreeSet<&str>,
    property: &str,
) -> bool {
    for obj in [Some(decl), action_v2_ext(other)].into_iter().flatten() {
        if v2_json_opt_array(obj, "commands").is_none() {
            return true;
        }
        let Some(receipt) = v2_json_get(obj, "acceptReceipt") else {
            continue;
        };
        if matches!(receipt, JsonValue::Null) {
            continue;
        }
        if !matches!(receipt, JsonValue::Object(_)) {
            return true;
        }
        let Some(&(binding_obj, _)) =
            v2_json_str(receipt, "binding").and_then(|name| binding_map.get(name))
        else {
            return true;
        };
        if !BTreeSet::contains(lineage, binding_obj) {
            continue;
        }
        if v2_json_str(receipt, "digestProperty").is_none_or(|prop| prop == property) {
            return true;
        }
        match v2_json_get(receipt, "resultBindings") {
            None | Some(JsonValue::Null) => {}
            Some(JsonValue::Object(map)) => {
                if map.contains_key(property) {
                    return true;
                }
            }
            Some(
                JsonValue::Bool(_)
                | JsonValue::Number(_)
                | JsonValue::String(_)
                | JsonValue::Array(_),
            ) => return true,
        }
    }
    false
}

fn collect_action_effects(
    ctx: &DispatchCtx<'_>,
    other: &ActionRoot,
    seeds: &mut BTreeSet<String>,
    edges: &mut BTreeMap<String, BTreeSet<String>>,
) -> bool {
    let writes_lineage = match touches_lineage(other, &ctx.lineage) {
        LineageTouch::None => return true,
        LineageTouch::Opaque => return false,
        LineageTouch::Direct { writes_lineage } => writes_lineage,
    };
    if !other.commands.is_empty()
        || other.effect_program.is_some()
        || other.synchronous_rule.is_some()
    {
        return false;
    }
    let Some(decl) = action_v2_decl(other) else {
        return false;
    };
    let Some(binding_map) = parse_action_bindings(decl) else {
        return false;
    };
    if accept_receipt_writes_status(other, decl, &binding_map, &ctx.lineage, ctx.property) {
        return false;
    }
    if writes_lineage
        && !binding_map
            .values()
            .any(|&(binding_obj, _)| BTreeSet::contains(&ctx.lineage, binding_obj))
    {
        return false;
    }
    let Some(status_writes) = collect_status_writes(decl, &ctx.lineage, ctx.property, &binding_map)
    else {
        return false;
    };
    for (&name, targets) in &status_writes {
        let Some(&(binding_obj, mode)) = binding_map.get(name) else {
            return false;
        };
        if mode == "produce" {
            continue;
        }
        let from_set =
            admitted_status_states(decl, name, binding_obj, ctx.property, ctx.all_states)
                .unwrap_or_else(|| ctx.all_states.clone());
        for &target in targets {
            for from in &from_set {
                if from.as_str() != target {
                    edges
                        .entry(from.clone())
                        .or_default()
                        .insert(target.to_owned());
                }
            }
        }
    }
    action_v2_commands(other).is_empty()
        || record_command_seeds(ctx, decl, &binding_map, &status_writes, seeds)
}

struct DispatchGraph {
    post_dispatch: BTreeSet<String>,
    edges: BTreeMap<String, BTreeSet<String>>,
}

fn post_dispatch_states(
    set: &ExtractedSet,
    kind: &str,
    lc: &Lifecycle,
    all_states: &BTreeSet<String>,
) -> Option<DispatchGraph> {
    let ctx = DispatchCtx {
        lineage: lineage_names(set, kind),
        property: lc.property.as_str(),
        all_states,
    };
    let mut seeds = BTreeSet::new();
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for tr in &lc.transitions {
        for from in &tr.from {
            edges.entry(from.clone()).or_default().insert(tr.to.clone());
        }
    }
    for other in &set.actions {
        if !collect_action_effects(&ctx, other, &mut seeds, &mut edges) {
            return None;
        }
    }
    let mut post_dispatch = seeds.clone();
    let mut stack: Vec<String> = seeds.into_iter().collect();
    while let Some(state) = stack.pop() {
        if let Some(nexts) = edges.get(&state) {
            for next in nexts {
                if post_dispatch.insert(next.clone()) {
                    stack.push(next.clone());
                }
            }
        }
    }
    Some(DispatchGraph {
        post_dispatch,
        edges,
    })
}

fn lifecycle_allows_local_cancel(lc: &Lifecycle, tr: &Transition) -> bool {
    if !lc.events.is_empty() || tr.trigger.is_some() || tr.mode.is_some() || tr.from.is_empty() {
        return false;
    }
    let terminal: BTreeSet<&str> = lc.terminal.iter().map(String::as_str).collect();
    let immutable: BTreeSet<&str> = lc.immutable.iter().map(String::as_str).collect();
    let ending_states: BTreeSet<&str> = lc.endings.iter().map(|e| e.state.as_str()).collect();
    let sources: BTreeSet<&str> = lc
        .transitions
        .iter()
        .flat_map(|t| t.from.iter().map(String::as_str))
        .collect();
    let mut saw_cancelled = false;
    for ending in &lc.endings {
        if ending.state == tr.to {
            if ending.outcome != LifecycleOutcome::Cancelled {
                return false;
            }
            saw_cancelled = true;
        }
    }
    saw_cancelled
        && BTreeSet::contains(&terminal, tr.to.as_str())
        && !BTreeSet::contains(&immutable, tr.to.as_str())
        && !BTreeSet::contains(&sources, tr.to.as_str())
        && terminal
            .iter()
            .all(|state| BTreeSet::contains(&ending_states, *state))
}

fn pure_cancel_write<'a>(
    action: &'a ActionRoot,
    kind: &'a str,
    lc: &'a Lifecycle,
    tr: &Transition,
) -> Option<StampedWrites<'a>> {
    if action.effect_program.is_some()
        || !matches!(
            action.writes.as_slice(),
            [w] if w.entity_kind == kind && w.change == WriteChange::Modified
        )
        || !action.commands.is_empty()
        || !action_v2_commands(action).is_empty()
        || action.compensation.is_some()
        || action.quantity_effect.is_some()
        || action.synchronous_rule.is_some()
        || !action.create_links.is_empty()
    {
        return None;
    }
    let (decl, ext) = (action_v2_decl(action)?, action_v2_ext(action)?);
    let no_side_effects = [decl, ext].iter().all(|obj| {
        [
            "linkWrites",
            "transfers",
            "timers",
            "ownedRows",
            "quantityEffects",
            "stateTransitions",
        ]
        .iter()
        .all(|key| v2_json_get(obj, key).is_none())
    });
    if !no_side_effects {
        return None;
    }
    let (statuses, writes): (Vec<_>, Vec<_>) = v2_json_array(decl, "writes")
        .iter()
        .partition(|write| v2_json_str(write, "property") == Some(lc.property.as_str()));
    let [write] = statuses.as_slice() else {
        return None;
    };
    let target_name = v2_json_str(write, "binding")?;
    let mut matched = None;
    for binding in bindings(decl) {
        let name = v2_json_str(binding, "name")?;
        let mode = v2_json_str(binding, "mode")?;
        if name == target_name {
            if v2_json_str(binding, "objectType") != Some(kind)
                || !matches!(mode, "consume" | "pin")
                || !matches_binding(write, binding, lc.property.as_str())
                || v2_json_get(write, "rule").and_then(v2_written_enum_state)
                    != Some(tr.to.as_str())
                || matched.is_some()
            {
                return None;
            }
            matched = Some(name);
        } else if mode != "pin" {
            return None;
        }
    }
    Some(StampedWrites {
        action_id: &action.action_id,
        lifecycle: lc.property.as_str(),
        decl,
        binding: matched?,
        kind,
        writes,
    })
}

pub(super) fn local_exit(
    set: &ExtractedSet,
    artifacts: &[ArtifactEnvelope],
    action: &ActionRoot,
    kind: &str,
    (lc, tr): (&Lifecycle, &Transition),
) -> Result<(), Option<String>> {
    if !lifecycle_allows_local_cancel(lc, tr) {
        return Err(None);
    }
    let stamped = pure_cancel_write(action, kind, lc, tr).ok_or(None)?;
    let all_states = lifecycle_states(set, kind, lc).ok_or(None)?;
    let graph = post_dispatch_states(set, kind, lc, &all_states).ok_or(None)?;
    let guard_states = admitted_status_states(
        stamped.decl,
        stamped.binding,
        kind,
        lc.property.as_str(),
        &all_states,
    )
    .ok_or(None)?;
    let local = graph
        .edges
        .get(tr.to.as_str())
        .is_none_or(BTreeSet::is_empty)
        && guard_states.iter().any(|s| s.as_str() != tr.to.as_str())
        && !BTreeSet::contains(&graph.post_dispatch, tr.to.as_str())
        && guard_states
            .iter()
            .all(|s| !BTreeSet::contains(&graph.post_dispatch, s.as_str()))
        && tr
            .from
            .iter()
            .all(|s| !BTreeSet::contains(&graph.post_dispatch, s.as_str()));
    if !local {
        return Err(None);
    }
    if !stamped.writes.is_empty() && BTreeSet::contains(&guard_states, tr.to.as_str()) {
        return Err(Some(format!(
            "`{}` can run again on a record it has already stopped",
            action.action_id
        )));
    }
    host_stamps::check(set, artifacts, &stamped).map_err(Some)
}
