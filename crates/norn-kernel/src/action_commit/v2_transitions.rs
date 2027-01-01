use std::collections::BTreeSet;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{ImplicitRead, LabelExpr};
use norn_ir::{PropertyId, RuntimeValue, Transition};

use crate::cell_host::JsonObject;
use crate::decision_commit::{FactEvent, TypeCatalog};
use crate::refusal::RefusalCategory;

use super::super::types::ActionCall;
use super::change::{rests_frozen, rules_of, stored_state};
use super::rules::{Snapshot, V2Policy};
use super::{Bound, Refused, typed};

pub(super) fn stored_states<X>(
    (catalog, policy, labels): (&TypeCatalog<'_>, &V2Policy, &LabelCatalog),
    row: &Bound,
    is_written: impl Fn(&str) -> bool,
    snapshot: &mut Snapshot,
) -> Result<Vec<ImplicitRead>, Refused<X>> {
    if !row.state.exists() {
        return Ok(Vec::new());
    }
    let object_type = &row.key.object_type;
    let rules = rules_of(catalog, object_type)?;
    let states = rules
        .lifecycles()
        .map(|lifecycle| lifecycle.property.as_str());
    let mut found = Vec::new();
    for state in states.filter(|state| is_written(state)) {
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
    Ok(found)
}

pub(super) fn transitions<X>(
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    row: &Bound,
    (after, written): (&mut JsonObject, Option<&BTreeSet<String>>),
) -> Result<Vec<FactEvent>, Refused<X>> {
    let local = call.action.action_id.rsplit('.').next().unwrap_or_default();
    let mut events = Vec::new();
    let rules = rules_of(catalog, &row.key.object_type)?;
    for lifecycle in rules.lifecycles() {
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
        let from = stored_state(catalog, row, (row.state.carried(), property));
        let unset = after
            .get(property)
            .is_none_or(|value| *value == RuntimeValue::Null);
        let to = match stored_state(catalog, row, (Some(after), property)) {
            Some(to) => to,
            None if from.is_none() && unset => {
                if row.state.exists() || lifecycle.initial.is_empty() {
                    continue;
                }
                let stated = catalog
                    .default_state(&row.key.object_type, property)
                    .filter(|state| lifecycle.initial.contains(state));
                let only = match lifecycle.initial.as_slice() {
                    [only] => Some(only.clone()),
                    _ => None,
                };
                let first = stated.or(only).ok_or_else(|| refused(None))?;
                after.insert(property.to_owned(), RuntimeValue::String(first.clone()));
                first
            }
            None => return Err(refused(None)),
        };
        let Some(from) = from else {
            let frozen = || {
                rules
                    .freezing()
                    .any(|other| rests_frozen(catalog, row, other))
            };
            if lifecycle.initial.contains(&to) && !frozen() {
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
            lifecycle: lifecycle.property.clone(),
            transition: chosen.id.clone(),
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
    transitions: &'t [Transition],
    local: &str,
    from: &String,
    to: &str,
) -> Option<&'t Transition> {
    let legal = |transition: &&Transition| transition.to == to && transition.from.contains(from);
    let mut candidates = transitions.iter().filter(legal);
    let first = candidates.next();
    transitions
        .iter()
        .filter(legal)
        .find(|transition| transition.id.as_str() == local)
        .or_else(|| first.filter(|_| candidates.next().is_none()))
}
