//! Propagate guards on immutable integer properties through the lifecycle.
//! Mutable fields may change in a transition or between transitions.

use super::{OctagonConstraint as C, OctagonDomain};
use norn_ir::{Lifecycle, Property, PropertyType};
use std::collections::BTreeMap;

fn constrain(domain: &mut OctagonDomain, guard: &str) -> Option<()> {
    for op in ["<=", ">=", "==", "<", ">"] {
        let Some((lhs, rhs)) = guard.split_once(op) else {
            continue;
        };
        let Some(var) = lhs
            .trim()
            .strip_prefix("self.")
            .and_then(|name| domain.lookup_var(name))
        else {
            return Some(());
        };
        let Ok(value) = rhs.trim().parse::<i64>() else {
            return Some(());
        };
        let value = i128::from(value);
        match op {
            "<" | "<=" => domain
                .add_constraint(C::UpperBound {
                    var,
                    bound: value.checked_sub(i128::from(op == "<"))?,
                })
                .ok()?,
            ">" | ">=" => domain
                .add_constraint(C::LowerBound {
                    var,
                    bound: value.checked_add(i128::from(op == ">"))?,
                })
                .ok()?,
            _ => {
                domain
                    .add_constraint(C::UpperBound { var, bound: value })
                    .ok()?;
                domain
                    .add_constraint(C::LowerBound { var, bound: value })
                    .ok()?;
            }
        }
        break;
    }
    Some(())
}

pub(super) fn unreachable(machine: &Lifecycle, properties: &[Property]) -> Option<Vec<usize>> {
    let names: Vec<_> = properties
        .iter()
        .filter(|p| {
            p.immutable_after_create.is_create_only()
                && !p.constraints.nullable
                && matches!(p.property_type, PropertyType::Integer { .. })
        })
        .map(|p| p.id.as_str())
        .collect();
    if names.is_empty()
        || names.len() > 8
        || machine.initial.is_empty()
        || machine.transitions.len() > 64
    {
        return None;
    }
    let top = OctagonDomain::with_vars(&names).ok()?;
    let mut guards = Vec::new();
    for transition in &machine.transitions {
        let mut guard = top.clone();
        for expr in &transition.guards {
            constrain(&mut guard, expr.as_str())?;
        }
        guards.push(guard);
    }
    if guards.iter().all(|guard| guard.semantically_eq(&top)) {
        return Some(Vec::new());
    }
    let mut at: BTreeMap<&str, OctagonDomain> = machine
        .initial
        .iter()
        .map(|name| (name.as_str(), top.clone()))
        .collect();
    let mut work = 4096_usize;
    loop {
        let mut changed = false;
        for (t, guard) in machine.transitions.iter().zip(&guards) {
            for source in &t.from {
                work = work.checked_sub(1)?;
                let Some(before) = at.get(source.as_str()) else {
                    continue;
                };
                let after = before.meet(guard).ok()?;
                if !after.is_satisfiable() {
                    continue;
                }
                let next = if let Some(previous) = at.get(t.to.as_str()) {
                    let joined = previous.join(&after).ok()?;
                    if previous.semantically_eq(&joined) {
                        continue;
                    }
                    previous.widen(&joined).ok()?
                } else {
                    after
                };
                at.insert(&t.to, next);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut blocked = Vec::new();
    for (i, (t, guard)) in machine.transitions.iter().zip(&guards).enumerate() {
        let mut possible = false;
        let mut reachable_origin = false;
        for source in &t.from {
            if let Some(before) = at.get(source.as_str()) {
                reachable_origin = true;
                possible |= before.meet(guard).ok()?.is_satisfiable();
            }
        }
        if reachable_origin && !possible {
            blocked.push(i);
        }
    }
    Some(blocked)
}
