//! Lifecycle parsing, transition derivation, ending validation (`LIFE-SOUND-1`)
//! and `EntityIR` v2 lowering for v2 objects.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::{BinOp, CoreProgram, Literal, Op};
use norn_ir::{LifecycleEnding, LifecycleOutcome};
use serde_json::{Value, json};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::names;
use super::model::{ActionDecl, InheritedSingleton, LifecycleDecl, ObjectDecl};
use super::syntax::Scope;
use crate::compiler::types::CompileError;

/// The property every v2 object lifecycle governs.
pub(super) const STATUS: &str = "status";

/// Derived transitions, outgoing source states and terminal states of a lifecycle.
struct DerivedLifecycle {
    transitions: BTreeMap<String, (Vec<String>, String)>,
    sources: BTreeSet<String>,
    terminal: Vec<String>,
}

/// Parses a `lifecycle: { states, initial, endings? }` record from TS AST.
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

/// Parses canonical JSON `endings` entries from a base entity envelope or v2 extension.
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

/// Copies inherited parent endings for states present on `child` that `child`
/// does not already classify.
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

/// Validates declared or inherited lifecycle endings of `object` against `actions`.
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

/// Lowers `object`'s own `status` lifecycle to an `EntityIR` v2 lifecycle JSON object.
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

/// Derives transitions, outgoing source states and terminal states for `object`'s
/// `status` lifecycle from `actions`. A produced row is born, never moved, so
/// its write adds no transition. States nothing leaves are terminal.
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
            let from = action
                .preconditions
                .iter()
                .find_map(|guard| {
                    required_states(
                        &guard.rule.program,
                        &write.binding,
                        !lifecycle.endings.is_empty(),
                    )
                })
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

/// Validates declared `endings` deterministically against `lifecycle.states`
/// and derived transitions/terminal states.
///
/// For an own lifecycle, final outcomes must align with terminal states,
/// `resting` must name a non-terminal state, and every terminal state must
/// declare an outcome when `endings` is supplied. For an inherited lifecycle,
/// subtype actions in this module may not transition out of an inherited final
/// ending.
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

/// The enum constant a program returns, if it returns one.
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

/// A refusal of the form `status !== A && status !== B` admits only A or B.
/// Keep the old projection for lifecycles without explicit endings.
fn required_states(core: &CoreProgram, binding: &str, multiple: bool) -> Option<Vec<String>> {
    let ops: BTreeMap<_, _> = core.body.lets.iter().map(|b| (b.id, &b.op)).collect();
    let mut pending = vec![core.body.result];
    let mut visited = BTreeSet::new();
    let mut states = BTreeSet::new();
    let is_status = |op: &Op| {
        matches!(op, Op::Read { path }
            if path.alias == binding && path.hops.is_empty() && path.property.0 == STATUS)
    };
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let Op::Bin { fun, lhs, rhs } = *ops.get(&id)? else {
            return None;
        };
        match fun {
            BinOp::And if multiple => pending.extend([*lhs, *rhs]),
            BinOp::Ne => {
                let (left, right) = (*ops.get(lhs)?, *ops.get(rhs)?);
                let value = if is_status(left) {
                    right
                } else if is_status(right) {
                    left
                } else {
                    return None;
                };
                states.insert(enum_constant(Some(value))?);
            }
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::TryMul
            | BinOp::NearestQuotients
            | BinOp::Min
            | BinOp::Max
            | BinOp::Eq
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or => return None,
        }
    }
    (!states.is_empty()).then(|| states.into_iter().collect())
}

fn local_name(id: &str) -> &str {
    id.rsplit_once('.').map_or(id, |(_, local)| local)
}
