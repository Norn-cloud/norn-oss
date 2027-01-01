use std::collections::BTreeSet;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{ImplicitRead, LabelExpr};
use norn_ir::{PropertyId, RuntimeValue, TransitionId};

use crate::cell_host::JsonObject;
use crate::decision_commit::FactEvent;
use crate::refusal::RefusalCategory;

use super::super::types::ActionCall;
use super::bind::state;
use super::rules::{Snapshot, V2Policy, V2Transition};
use super::{Bound, Refused, typed};

pub(super) fn stored_states(
    (policy, labels): (&V2Policy, &LabelCatalog),
    row: &Bound,
    is_written: impl Fn(&str) -> bool,
    snapshot: &mut Snapshot,
) -> Vec<ImplicitRead> {
    let object_type = &row.key.object_type;
    let states = policy.lifecycles.get(object_type).into_iter().flatten();
    let states = states.map(|lifecycle| lifecycle.property.as_str());
    let mut found = Vec::new();
    for state in states.filter(|state| row.state.exists() && is_written(state)) {
        let path = ReadPath {
            alias: row.name.clone(),
            hops: Vec::new(),
            property: PropertyId(state.to_owned()),
        };
        let held = (row.key.clone(), row.state.version);
        snapshot.0.insert(path.clone(), held);
        let label = policy.label(labels, object_type, state);
        found.push(ImplicitRead {
            guard: ValueId::from_raw(0),
            label: LabelExpr::Join {
                parts: vec![LabelExpr::Static { label }, LabelExpr::RowMarkings { path }],
            },
        });
    }
    found
}

pub(super) fn transitions<X>(
    policy: &V2Policy,
    call: &ActionCall<'_>,
    row: &Bound,
    (after, written): (&mut JsonObject, Option<&BTreeSet<String>>),
) -> Result<Vec<FactEvent>, Refused<X>> {
    let local = call.action.action_id.rsplit('.').next().unwrap_or_default();
    let mut events = Vec::new();
    for lifecycle in policy
        .lifecycles
        .get(&row.key.object_type)
        .into_iter()
        .flatten()
    {
        let property = lifecycle.property.as_str();
        let refused = |to: Option<&str>| {
            typed(
                "lifecycle.transition",
                RefusalCategory::Precondition,
                &format!("{property} cannot move to {}", to.unwrap_or("null")),
            )
        };
        if written.is_none_or(|written| written.contains(property)) {
            row.state.decides(property);
            row.state.settles(property);
        }
        let from = state(row.state.carried(), property);
        let unset = after
            .get(property)
            .is_none_or(|value| *value == RuntimeValue::Null);
        let to = match state(Some(after), property) {
            Some(to) => to,
            None if from.is_none() && unset => {
                match (row.state.exists(), lifecycle.initial.as_slice()) {
                    (false, [only]) => {
                        after.insert(property.to_owned(), RuntimeValue::String(only.clone()));
                        only.clone()
                    }
                    (true, _) | (false, []) => continue,
                    (false, _) => return Err(refused(None)),
                }
            }
            None => return Err(refused(None)),
        };
        let Some(from) = from else {
            if lifecycle.starts_at(&to) {
                continue;
            }
            return Err(refused(Some(&to)));
        };
        if from == to {
            continue;
        }
        let chosen = declared_transition(&lifecycle.transitions, local, &from, &to)
            .ok_or_else(|| refused(Some(&to)))?;
        events.push(FactEvent::Transitioned {
            key: row.key.clone(),
            lifecycle: PropertyId(property.to_owned()),
            transition: TransitionId(chosen.id.clone()),
            from,
            to,
        });
    }
    Ok(events)
}

pub(super) fn authorized(row: &Bound, after: &JsonObject, moved: &[FactEvent]) -> JsonObject {
    let mut values = after.clone();
    if !row.state.exists() {
        return values;
    }
    for event in moved {
        if let FactEvent::Transitioned {
            key,
            lifecycle,
            from,
            ..
        } = event
            && *key == row.key
        {
            values.insert(lifecycle.0.clone(), RuntimeValue::String(from.clone()));
        }
    }
    values
}

fn declared_transition<'t>(
    transitions: &'t [V2Transition],
    local: &str,
    from: &String,
    to: &str,
) -> Option<&'t V2Transition> {
    let legal = |transition: &&V2Transition| transition.to == to && transition.from.contains(from);
    let mut candidates = transitions.iter().filter(legal);
    let first = candidates.next();
    transitions
        .iter()
        .filter(legal)
        .find(|transition| transition.id == local)
        .or_else(|| first.filter(|_| candidates.next().is_none()))
}
