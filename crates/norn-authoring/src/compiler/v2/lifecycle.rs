#![doc = " Lifecycle parsing, transition derivation, ending validation (`LIFE-SOUND-1`)"]
#![doc = " and `EntityIR` v2 lowering for v2 objects."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::{BinOp, CoreProgram, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::{LifecycleEnding, LifecycleOutcome};
use serde_json::{Value, json};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::names;
use super::model::{ActionDecl, GuardDecl, InheritedSingleton, LifecycleDecl, ObjectDecl};
use super::syntax::Scope;
use crate::compiler::types::CompileError;

#[doc = " The property every v2 object lifecycle governs."]
pub(super) const STATUS: &str = "status";

#[doc = " Derived transitions, outgoing source states and terminal states of a lifecycle."]
struct DerivedLifecycle {
    transitions: BTreeMap<String, (Vec<String>, String)>,
    sources: BTreeSet<String>,
    terminal: Vec<String>,
}

#[doc = " Parses a `lifecycle: { states, initial, endings? }` record from TS AST."]
pub(super) fn parse_decl(scope: &Scope, node: P<Node>) -> Result<LifecycleDecl, CompileError> {
    let record = scope.record(
        node,
        &["states", "initial", "endings"],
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
    Ok(LifecycleDecl {
        states,
        initial: initial.to_owned(),
        endings,
    })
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

#[doc = " Parses canonical JSON `endings` entries from a base entity envelope or v2 extension."]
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

#[doc = " Copies inherited parent endings for states present on `child` that `child`"]
#[doc = " does not already classify."]
pub(super) fn merge_inherited_endings(child: &mut LifecycleDecl, parent: &LifecycleDecl) {
    if parent.endings.is_empty() {
        return;
    }
    let states: BTreeSet<&str> = child.states.iter().map(String::as_str).collect();
    let mut own: BTreeSet<String> = child
        .endings
        .iter()
        .map(|entry| entry.state.clone())
        .collect();
    for ending in &parent.endings {
        if BTreeSet::contains(&states, ending.state.as_str()) && own.insert(ending.state.clone()) {
            child.endings.push(ending.clone());
        }
    }
}

#[doc = " Validates declared or inherited lifecycle endings of `object` against `actions`."]
pub(super) fn validate_object(object: &ObjectDecl, actions: &[&ActionDecl]) -> Result<(), String> {
    let Some(lifecycle) = object.lifecycle.as_ref() else {
        return Ok(());
    };
    if lifecycle.endings.is_empty() {
        return Ok(());
    }
    let derived = derive(object, lifecycle, actions);
    validate_endings(object, lifecycle, &derived)
}

#[doc = " Lowers `object`'s own `status` lifecycle to an `EntityIR` v2 lifecycle JSON object."]
pub(super) fn lower_json(
    object: &ObjectDecl,
    lifecycle: &LifecycleDecl,
    actions: &[&ActionDecl],
) -> Result<Value, String> {
    let derived = derive(object, lifecycle, actions);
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
    }
    Ok(out)
}

#[doc = " Derives transitions, outgoing source states and terminal states for `object`'s"]
#[doc = " `status` lifecycle from `actions`. A produced row is born, never moved, so"]
#[doc = " its write adds no transition. States nothing leaves are terminal."]
fn derive(
    object: &ObjectDecl,
    lifecycle: &LifecycleDecl,
    actions: &[&ActionDecl],
) -> DerivedLifecycle {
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
            let Some(to) =
                (!born && write.object_type == object.name && write.property.0 == STATUS)
                    .then(|| constant_enum(&write.rule.program))
                    .flatten()
            else {
                continue;
            };
            let from = if lifecycle.endings.is_empty() {
                action
                    .preconditions
                    .iter()
                    .find_map(|guard| required_states(&guard.rule.program, &write.binding))
            } else {
                admitted_from_states(
                    &action.preconditions,
                    &write.binding,
                    &lifecycle.states,
                    &to,
                )
            }
            .unwrap_or_else(|| {
                lifecycle
                    .states
                    .iter()
                    .filter(|state| **state != to)
                    .cloned()
                    .collect()
            });
            let id = local_name(&action.contract.action_id).to_owned();
            transitions.entry(id).or_insert((from, to));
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
    DerivedLifecycle {
        transitions,
        sources,
        terminal,
    }
}

#[doc = " Validates declared `endings` deterministically against `lifecycle.states`"]
#[doc = " and derived transitions/terminal states."]
#[doc = ""]
#[doc = " For an own lifecycle, final outcomes must align with terminal states,"]
#[doc = " `resting` must name a non-terminal state, and every terminal state must"]
#[doc = " declare an outcome when `endings` is supplied. For an inherited lifecycle,"]
#[doc = " subtype actions in this module may not transition out of an inherited final"]
#[doc = " ending."]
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

#[doc = " The enum constant a program returns, if it returns one."]
fn constant_enum(core: &CoreProgram) -> Option<String> {
    let result = core.body.lets.iter().find(|op| op.id == core.body.result)?;
    enum_constant(Some(&result.op))
}

fn enum_constant(op: Option<&Op>) -> Option<String> {
    if let Some(Op::Const {
        value: Literal::Enum(state),
    }) = op
    {
        Some(state.clone())
    } else {
        None
    }
}

#[doc = " Keep the legacy projection for lifecycles without explicit endings."]
fn required_states(core: &CoreProgram, binding: &str) -> Option<Vec<String>> {
    let ops: BTreeMap<_, _> = core.body.lets.iter().map(|b| (b.id, &b.op)).collect();
    let is_status = |op: &Op| {
        matches!(op, Op::Read { path }
            if path.alias == binding && path.hops.is_empty() && path.property.0 == STATUS)
    };
    let Op::Bin {
        fun: BinOp::Ne,
        lhs,
        rhs,
    } = *ops.get(&core.body.result)?
    else {
        return None;
    };
    let (left, right) = (*ops.get(lhs)?, *ops.get(rhs)?);
    let value = if is_status(left) {
        right
    } else if is_status(right) {
        left
    } else {
        return None;
    };
    Some(vec![enum_constant(Some(value))?])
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
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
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
    core: &CoreProgram,
    binding: &str,
    states: &[String],
) -> Option<BTreeSet<String>> {
    if !core.tables.is_empty() || core.body.lets.len() > MAX_GUARD_LETS {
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
        let StatusVal::Bool(refused) = eval_status_expr(&ctx, core.body.result, 0, &mut memo)?
        else {
            return None;
        };
        if !refused {
            admitted.insert(state.clone());
        }
    }
    Some(admitted)
}

#[doc = " Intersects all pure-status refusal preconditions on `binding` for lifecycles"]
#[doc = " declaring explicit `endings`, dropping `to` so transitions stay non-reflexive."]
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
    (!from.is_empty()).then_some(from)
}

fn local_name(id: &str) -> &str {
    id.rsplit_once('.').map_or(id, |(_, local)| local)
}
