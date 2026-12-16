#![doc = " Lifecycle transition validation and post-state authorization projection for v2 actions."]

use norn_ir::{PropertyId, RuntimeValue, TransitionId};

use crate::cell_host::JsonObject;
use crate::decision_commit::FactEvent;
use crate::refusal::RefusalCategory;

use super::super::types::ActionCall;
use super::bind::state;
use super::rules::{V2Policy, V2Transition};
use super::{Bound, Refused, typed};

#[doc = " The lifecycle events of writing `after` over `row`. A produced row takes"]
#[doc = " its written state, or its lifecycle's one initial state, which must be"]
#[doc = " initial; an existing row may not clear its state, nor leave it but by a"]
#[doc = " declared transition."]
pub(super) fn transitions<X>(
    policy: &V2Policy,
    call: &ActionCall<'_>,
    row: &Bound,
    after: &mut JsonObject,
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
        let from = state(row.state.values.as_ref(), property);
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

#[doc = " The values `row`'s post-state `after` is authorized on: as written for a"]
#[doc = " produced row; for an existing row, which bind authorized on its"]
#[doc = " pre-state, as written except each lifecycle property a declared"]
#[doc = " transition in `moved` changed, which keeps its pre-state value."]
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
