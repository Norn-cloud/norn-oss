//! Propagate guards on immutable integer properties through the lifecycle.
//! Mutable fields may change in a transition or between transitions.

use super::{OctagonConstraint as C, OctagonDomain};
use norn_ir::{Lifecycle, Property, PropertyType};
use std::collections::BTreeMap;

fn constrain(
    domain: &mut OctagonDomain,
    predicate: &crate::lifecycle_guard::Predicate,
) -> Option<()> {
    use crate::lifecycle_guard::Predicate as P;
    match predicate {
        P::And(left, right) => {
            constrain(domain, left)?;
            constrain(domain, right)
        }
        P::Eq(left, right) => constrain_comparison(domain, left, right, "=="),
        P::Lt(left, right) => constrain_comparison(domain, left, right, "<"),
        P::Le(left, right) => constrain_comparison(domain, left, right, "<="),
        P::Gt(left, right) => constrain_comparison(domain, left, right, ">"),
        P::Ge(left, right) => constrain_comparison(domain, left, right, ">="),
        P::Add(_, _) | P::Sub(_, _) => None,
        P::Bool(_)
        | P::Ne(_, _)
        | P::Or(_, _)
        | P::Not(_)
        | P::Read(_)
        | P::Int(_)
        | P::Decimal(_)
        | P::Text(_)
        | P::Enum(_)
        | P::None => Some(()),
    }
}

fn constrain_comparison(
    domain: &mut OctagonDomain,
    left: &crate::lifecycle_guard::Predicate,
    right: &crate::lifecycle_guard::Predicate,
    op: &str,
) -> Option<()> {
    use crate::lifecycle_guard::Predicate as P;
    let (path, value, op) = match (left, right) {
        (P::Read(path), P::Int(value)) => (path, *value, op),
        (P::Int(value), P::Read(path)) => {
            let reversed = match op {
                "<" => ">",
                "<=" => ">=",
                ">" => "<",
                ">=" => "<=",
                other => other,
            };
            (path, *value, reversed)
        }
        _ => return Some(()),
    };
    if path.alias != "self" || !path.hops.is_empty() {
        return None;
    }
    let Some(var) = domain.lookup_var(path.property.as_str()) else {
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
        "==" => {
            domain
                .add_constraint(C::UpperBound { var, bound: value })
                .ok()?;
            domain
                .add_constraint(C::LowerBound { var, bound: value })
                .ok()?;
        }
        _ => return Some(()),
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
        for expression in &transition.guards {
            let predicate = crate::lifecycle_guard::predicate(expression)?;
            constrain(&mut guard, &predicate)?;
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
