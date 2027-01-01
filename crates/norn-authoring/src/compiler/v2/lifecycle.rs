use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::{LifecycleEnding, LifecycleOutcome};
use serde_json::{Value, json};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::names;
use super::model::{ActionDecl, GuardDecl, InheritedSingleton, LifecycleDecl, ObjectDecl};
use super::syntax::Scope;
use crate::compiler::types::CompileError;

pub(super) const STATUS: &str = "status";

struct DerivedLifecycle {
    transitions: BTreeMap<String, (Vec<String>, String)>,
    sources: BTreeSet<String>,
    terminal: Vec<String>,
}

pub(super) fn parse_decl(scope: &Scope, node: P<Node>) -> Result<LifecycleDecl, CompileError> {
    let record = scope.record(
        node,
        &["states", "initial", "endings", "immutableStates"],
        &["states", "initial"],
    )?;
    let states = names(scope, record.require("states")?)?;
    let declared: BTreeSet<&str> = states.iter().map(String::as_str).collect();
    let initial_node = record.require("initial")?;
    let initial = scope.string(initial_node)?;
    if !BTreeSet::contains(&declared, initial) {
        return Err(CompileError::new(
            "NORN-V2-NAME",
            format!("initial state {initial:?} is not one of the states"),
            initial_node,
        ));
    }
    let endings = match record.get("endings") {
        None => Vec::new(),
        Some(endings_node) => parse_endings(scope, &declared, endings_node)?,
    };
    let immutable = match record.get("immutableStates") {
        None => Vec::new(),
        Some(imm_node) => parse_immutable_states(scope, &declared, imm_node)?,
    };
    Ok(LifecycleDecl {
        states,
        initial: initial.to_owned(),
        endings,
        immutable,
    })
}

fn parse_immutable_states(
    scope: &Scope,
    declared: &BTreeSet<&str>,
    node: P<Node>,
) -> Result<Vec<String>, CompileError> {
    let items = scope.list(node)?;
    if items.is_empty() {
        return Err(CompileError::new(
            "NORN-V2-LIFECYCLE",
            "immutableStates must list at least one state, or omit immutableStates",
            node,
        ));
    }
    let mut out = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for item in items {
        let state = scope.string(item)?;
        if !BTreeSet::contains(declared, state) {
            return Err(CompileError::new(
                "NORN-V2-LIFECYCLE",
                format!("immutable state {state:?} is not one of the states"),
                item,
            ));
        }
        if !seen.insert(state) {
            return Err(CompileError::new(
                "NORN-V2-LIFECYCLE",
                format!("duplicate immutable state {state:?}"),
                item,
            ));
        }
        out.push(state.to_owned());
    }
    Ok(out)
}

fn parse_endings(
    scope: &Scope,
    declared: &BTreeSet<&str>,
    node: P<Node>,
) -> Result<Vec<LifecycleEnding>, CompileError> {
    let entries = scope.entries(node)?;
    if entries.is_empty() {
        return Err(CompileError::new(
            "NORN-V2-LIFECYCLE",
            "lifecycle endings must declare at least one state outcome, or omit endings",
            node,
        ));
    }
    let mut out = Vec::with_capacity(entries.len());
    for (state, outcome_node, prop) in entries {
        if !BTreeSet::contains(declared, state) {
            return Err(CompileError::new(
                "NORN-V2-LIFECYCLE",
                format!("ending state {state:?} is not one of the states"),
                prop,
            ));
        }
        let raw = scope.string(outcome_node)?;
        let outcome = parse_outcome(raw).ok_or_else(|| {
            CompileError::new(
                "NORN-V2-LIFECYCLE",
                format!(
                    "ending outcome {raw:?} is not completed, compensated, cancelled, breached_visible or resting"
                ),
                outcome_node,
            )
        })?;
        out.push(LifecycleEnding {
            state: state.to_owned(),
            outcome,
        });
    }
    Ok(out)
}

pub(super) fn parse_json_endings(
    raw: Option<&Value>,
    allowed: Option<&BTreeSet<&str>>,
) -> Option<Vec<LifecycleEnding>> {
    let Some(value) = raw else {
        return Some(Vec::new());
    };
    let out = serde_json::from_value::<Vec<LifecycleEnding>>(value.clone()).ok()?;
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for entry in &out {
        let state = entry.state.as_str();
        if state.is_empty() || !seen.insert(state) {
            return None;
        }
        if let Some(allowed) = allowed
            && !BTreeSet::contains(allowed, state)
        {
            return None;
        }
    }
    Some(out)
}

pub(super) fn merge_inherited_endings(child: &mut LifecycleDecl, parent: &LifecycleDecl) {
    let states: BTreeSet<&str> = child.states.iter().map(String::as_str).collect();
    if !parent.endings.is_empty() {
        let mut own: BTreeSet<String> = child
            .endings
            .iter()
            .map(|entry| entry.state.clone())
            .collect();
        for ending in &parent.endings {
            if BTreeSet::contains(&states, ending.state.as_str())
                && own.insert(ending.state.clone())
            {
                child.endings.push(ending.clone());
            }
        }
    }
    if !parent.immutable.is_empty() {
        let mut own: BTreeSet<String> = child.immutable.iter().cloned().collect();
        for state in &parent.immutable {
            if BTreeSet::contains(&states, state.as_str()) && own.insert(state.clone()) {
                child.immutable.push(state.clone());
            }
        }
    }
}

pub(super) fn validate_object(object: &ObjectDecl, actions: &[&ActionDecl]) -> Result<(), String> {
    let Some(lifecycle) = object.lifecycle.as_ref() else {
        return Ok(());
    };
    let derived = derive(object, lifecycle, actions)?;
    validate_endings(object, lifecycle, &derived)
}

pub(super) fn lower_json(
    object: &ObjectDecl,
    lifecycle: &LifecycleDecl,
    actions: &[&ActionDecl],
) -> Result<Value, String> {
    let derived = derive(object, lifecycle, actions)?;
    validate_endings(object, lifecycle, &derived)?;
    let transitions: Vec<Value> = derived
        .transitions
        .into_iter()
        .map(|(id, (from, to))| json!({ "id": id, "from": from, "to": to }))
        .collect();
    let mut out = json!({ "property": STATUS, "initial": [lifecycle.initial] });
    if let Some(map) = out.as_object_mut() {
        if !derived.terminal.is_empty() {
            map.insert("terminal".to_owned(), json!(derived.terminal));
        }
        if !transitions.is_empty() {
            map.insert("transitions".to_owned(), Value::Array(transitions));
        }
        if !lifecycle.endings.is_empty() {
            map.insert("endings".to_owned(), json!(lifecycle.endings));
        }
        if !lifecycle.immutable.is_empty() {
            map.insert("immutable".to_owned(), json!(lifecycle.immutable));
        }
    }
    Ok(out)
}

fn derive(
    object: &ObjectDecl,
    lifecycle: &LifecycleDecl,
    actions: &[&ActionDecl],
) -> Result<DerivedLifecycle, String> {
    let mut transitions: BTreeMap<String, (Vec<String>, String)> = BTreeMap::new();
    for action in actions {
        let produced: BTreeSet<&str> = action
            .contract
            .bindings
            .iter()
            .filter(|binding| binding.mode == BindingMode::Produce)
            .map(|binding| binding.name.as_str())
            .collect();
        for write in &action.writes {
            let born = BTreeSet::contains(&produced, write.binding.as_str());
            if born || write.object_type != object.name || write.property.0 != STATUS {
                continue;
            }
            let id = local_name(&action.contract.action_id);
            let mut work = MAX_GUARD_LETS;
            let target = destination(
                &write.rule.program.body,
                &write.binding,
                &lifecycle.states,
                &mut Vec::new(),
                &mut work,
            )
                .map_err(|detail| format!(
                    "lifecycle of {}: action {id:?} writes {}.status with {detail}. Use a single declared destination per action and object type",
                    object.name.0, write.binding
                ))?;
            let Some(Destination { to, origins }) = target else {
                continue;
            };
            let mut from =
                admitted_from_states(&action.preconditions, &write.binding, &lifecycle.states, to)
                    .unwrap_or_else(|| {
                        lifecycle
                            .states
                            .iter()
                            .filter(|state| **state != to)
                            .cloned()
                            .collect()
                    });
            from.retain(|state| origins.contains(state.as_str()));
            if from.is_empty() {
                continue;
            }
            insert_transition(
                &mut transitions,
                id.to_owned(),
                &write.binding,
                from,
                to.to_owned(),
            )?;
        }
    }
    let sources: BTreeSet<String> = transitions
        .values()
        .flat_map(|(from, _)| from.iter().cloned())
        .collect();
    let states: BTreeSet<&str> = lifecycle.states.iter().map(String::as_str).collect();
    let terminal: Vec<String> = states
        .into_iter()
        .filter(|state| !BTreeSet::contains(&sources, *state))
        .map(str::to_owned)
        .collect();
    Ok(DerivedLifecycle {
        transitions,
        sources,
        terminal,
    })
}

fn insert_transition(
    transitions: &mut BTreeMap<String, (Vec<String>, String)>,
    id: String,
    binding: &str,
    from: Vec<String>,
    to: String,
) -> Result<(), String> {
    if let Some((existing_from, existing_to)) = transitions.get(&id) {
        if existing_to != &to || existing_from != &from {
            return Err(format!(
                "action {id:?} has different lifecycle destinations or source states for binding {binding:?}. Each action needs one transition per object type. Keep atomic changes together and model distinct effects as data"
            ));
        }
        return Ok(());
    }
    transitions.insert(id, (from, to));
    Ok(())
}

fn validate_endings(
    object: &ObjectDecl,
    lifecycle: &LifecycleDecl,
    derived: &DerivedLifecycle,
) -> Result<(), String> {
    if lifecycle.endings.is_empty() {
        return Ok(());
    }
    let object_name = &object.name.0;
    let inherited =
        BTreeSet::contains(&object.inherited.singletons, &InheritedSingleton::Lifecycle);
    let declared: BTreeSet<&str> = lifecycle.states.iter().map(String::as_str).collect();
    let terminal: BTreeSet<&str> = derived.terminal.iter().map(String::as_str).collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for entry in &lifecycle.endings {
        let state = entry.state.as_str();
        if !BTreeSet::contains(&declared, state) {
            return Err(format!(
                "lifecycle of {object_name}: ending state {state:?} is not one of the declared states"
            ));
        }
        if !seen.insert(state) {
            return Err(format!(
                "lifecycle of {object_name}: ending state {state:?} is declared more than once"
            ));
        }
        if inherited {
            if entry.outcome.is_final() && BTreeSet::contains(&derived.sources, state) {
                return Err(format!(
                    "lifecycle of {object_name}: inherited ending {state:?} has final outcome {:?} but an action transitions out of it",
                    outcome_name(entry.outcome)
                ));
            }
            continue;
        }
        let is_terminal = BTreeSet::contains(&terminal, state);
        if entry.outcome.is_final() && !is_terminal {
            return Err(format!(
                "lifecycle of {object_name}: ending {state:?} has final outcome {:?} but is not a terminal state; remove outgoing transitions or declare it resting",
                outcome_name(entry.outcome)
            ));
        }
        if !entry.outcome.is_final() && is_terminal {
            return Err(format!(
                "lifecycle of {object_name}: terminal state {state:?} cannot have outcome \"resting\"; declare a final outcome"
            ));
        }
    }
    if !inherited {
        for &missing in &terminal {
            if !BTreeSet::contains(&seen, missing) {
                return Err(format!(
                    "lifecycle of {object_name}: terminal state {missing:?} has no declared ending; when endings is supplied, every terminal state must declare an outcome"
                ));
            }
        }
    }
    Ok(())
}

fn parse_outcome(raw: &str) -> Option<LifecycleOutcome> {
    match raw {
        "completed" => Some(LifecycleOutcome::Completed),
        "compensated" => Some(LifecycleOutcome::Compensated),
        "cancelled" => Some(LifecycleOutcome::Cancelled),
        "breached_visible" => Some(LifecycleOutcome::BreachedVisible),
        "resting" => Some(LifecycleOutcome::Resting),
        _ => None,
    }
}

const fn outcome_name(outcome: LifecycleOutcome) -> &'static str {
    match outcome {
        LifecycleOutcome::Completed => "completed",
        LifecycleOutcome::Compensated => "compensated",
        LifecycleOutcome::Cancelled => "cancelled",
        LifecycleOutcome::BreachedVisible => "breached_visible",
        LifecycleOutcome::Resting => "resting",
    }
}

struct Destination<'a> {
    to: &'a str,
    origins: BTreeSet<&'a str>,
}

fn destination<'a>(
    block: &'a Block,
    binding: &str,
    states: &'a [String],
    parents: &mut Vec<&'a Block>,
    work: &mut usize,
) -> Result<Option<Destination<'a>>, &'static str> {
    if parents.len() >= MAX_EVAL_DEPTH || *work == 0 {
        return Err("a status expression exceeding the analysis budget");
    }
    *work = work.saturating_sub(1);
    let entry = std::iter::once(block)
        .chain(parents.iter().rev().copied())
        .find_map(|scope| scope.lets.iter().find(|var| var.id == block.result))
        .ok_or("an unresolved status expression")?;
    if let Op::Const {
        value: Literal::Enum(state),
    } = &entry.op
    {
        return Ok(Some(Destination {
            to: state,
            origins: states.iter().map(String::as_str).collect(),
        }));
    }
    if let Op::Read { path } = &entry.op
        && path.alias == binding
        && path.hops.is_empty()
        && path.property.0 == STATUS
    {
        return Ok(None);
    }
    if let Op::If {
        cond,
        then,
        otherwise,
    } = &entry.op
    {
        parents.push(block);
        let mut yes = destination(then, binding, states, parents, work)?;
        let mut no = destination(otherwise, binding, states, parents, work)?;
        let lets = parents
            .iter()
            .flat_map(|scope| scope.lets.iter())
            .map(|variable| (variable.id, variable))
            .collect::<BTreeMap<_, _>>();
        parents.pop();
        if lets.len() > MAX_GUARD_LETS {
            return Err("a condition exceeding the analysis budget");
        }
        for (arm, value) in [(&mut yes, true), (&mut no, false)] {
            if let Some(target) = arm {
                target.origins.retain(|state| {
                    let ctx = StatusEvalCtx {
                        lets: &lets,
                        binding,
                        state,
                    };
                    eval_status_expr(&ctx, *cond, 0, &mut BTreeMap::new())
                        != Some(StatusVal::Bool(!value))
                });
            }
        }
        return match (yes, no) {
            (Some(mut left), Some(right)) if left.to == right.to => {
                left.origins.extend(right.origins);
                Ok(Some(left))
            }
            (Some(_), Some(_)) => Err("multiple possible destinations"),
            (left, right) => Ok(left.or(right)),
        };
    }
    Err("an unsupported dynamic destination")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusVal<'a> {
    Enum(&'a str),
    Bool(bool),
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

const MAX_GUARD_LETS: usize = 256;
const MAX_EVAL_DEPTH: usize = 64;

struct StatusEvalCtx<'a, 'b> {
    lets: &'b BTreeMap<ValueId, &'a Let>,
    binding: &'b str,
    state: &'a str,
}

fn eval_status_expr<'a>(
    ctx: &StatusEvalCtx<'a, '_>,
    id: ValueId,
    depth: usize,
    memo: &mut BTreeMap<ValueId, Option<StatusVal<'a>>>,
) -> Option<StatusVal<'a>> {
    if depth > MAX_EVAL_DEPTH {
        return None;
    }
    if let Some(&cached) = memo.get(&id) {
        return cached;
    }
    let next_depth = depth.saturating_add(1);
    let entry = ctx.lets.get(&id).copied()?;
    let val = match &entry.op {
        Op::Read { path }
            if path.alias == ctx.binding && path.hops.is_empty() && path.property.0 == STATUS =>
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
        } => match eval_status_expr(ctx, *arg, next_depth, memo) {
            Some(StatusVal::Bool(value)) => Some(StatusVal::Bool(!value)),
            Some(StatusVal::Enum(_)) | None => None,
        },
        Op::Bin { fun, lhs, rhs } => {
            let left = eval_status_expr(ctx, *lhs, next_depth, memo);
            let right = eval_status_expr(ctx, *rhs, next_depth, memo);
            match (left, right) {
                (Some(a), Some(b)) => eval_status_bin(*fun, a, b),
                (Some(StatusVal::Bool(known)), None) | (None, Some(StatusVal::Bool(known)))
                    if matches!((*fun, known), (BinOp::Or, true) | (BinOp::And, false)) =>
                {
                    Some(StatusVal::Bool(known))
                }
                _ => None,
            }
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
    };
    memo.insert(id, val);
    val
}

fn guard_admitted_states(
    core: &CoreProgram,
    binding: &str,
    states: &[String],
) -> Option<BTreeSet<String>> {
    if !core.tables.is_empty()
        || core.body.lets.len() > MAX_GUARD_LETS
        || !core.body.lets.iter().any(|entry| {
            matches!(&entry.op, Op::Read { path }
                if path.alias == binding && path.hops.is_empty() && path.property.0 == STATUS)
        })
    {
        return None;
    }
    let lets: BTreeMap<ValueId, &Let> = core
        .body
        .lets
        .iter()
        .map(|entry| (entry.id, entry))
        .collect();
    let mut admitted = BTreeSet::new();
    for state in states {
        let ctx = StatusEvalCtx {
            lets: &lets,
            binding,
            state: state.as_str(),
        };
        let mut memo = BTreeMap::new();
        if eval_status_expr(&ctx, core.body.result, 0, &mut memo) != Some(StatusVal::Bool(true)) {
            admitted.insert(state.clone());
        }
    }
    (admitted.len() < states.len()).then_some(admitted)
}

fn admitted_from_states(
    guards: &[GuardDecl],
    binding: &str,
    states: &[String],
    to: &str,
) -> Option<Vec<String>> {
    let mut admitted: Option<BTreeSet<String>> = None;
    for guard in guards {
        let Some(next) = guard_admitted_states(&guard.rule.program, binding, states) else {
            continue;
        };
        admitted = Some(match admitted {
            None => next,
            Some(current) => current.intersection(&next).cloned().collect(),
        });
    }
    let from: Vec<String> = admitted?
        .into_iter()
        .filter(|state| state.as_str() != to)
        .collect();
    Some(from)
}

fn local_name(id: &str) -> &str {
    id.rsplit_once('.').map_or(id, |(_, local)| local)
}
