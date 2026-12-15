//! Propagate guards on immutable integer properties through the lifecycle.

use std::collections::BTreeMap;

use norn_ir::{Lifecycle, Property, PropertyType};

use super::{OctagonConstraint as C, OctagonDomain};
use crate::lifecycle_guard::Predicate as P;

fn constrain(domain: &mut OctagonDomain, pred: &P) -> Option<()> {
    let (l, r, is_eq, upper, strict) = match pred {
        P::And(l, r) => {
            constrain(domain, l)?;
            return constrain(domain, r);
        }
        P::Eq(l, r) => (l, r, true, false, false),
        P::Lt(l, r) => (l, r, false, true, true),
        P::Le(l, r) => (l, r, false, true, false),
        P::Gt(l, r) => (l, r, false, false, true),
        P::Ge(l, r) => (l, r, false, false, false),
        P::Add(..) | P::Sub(..) => return None,
        P::Bool(_)
        | P::Ne(..)
        | P::Or(..)
        | P::Not(_)
        | P::Read(_)
        | P::Int(_)
        | P::Decimal(_)
        | P::Text(_)
        | P::Enum(_)
        | P::None => return Some(()),
    };
    let (path, value, upper) = match (l.as_ref(), r.as_ref()) {
        (P::Read(p), P::Int(v)) => (p, i128::from(*v), upper),
        (P::Int(v), P::Read(p)) => (p, i128::from(*v), !upper),
        _ => return Some(()),
    };
    if path.alias != "self" || !path.hops.is_empty() {
        return None;
    }
    let Some(var) = domain.lookup_var(path.property.as_str()) else {
        return Some(());
    };
    let delta = i128::from(strict);
    if is_eq {
        domain
            .add_constraint(C::UpperBound { var, bound: value })
            .ok()?;
        domain
            .add_constraint(C::LowerBound { var, bound: value })
            .ok()?;
    } else if upper {
        domain
            .add_constraint(C::UpperBound {
                var,
                bound: value.checked_sub(delta)?,
            })
            .ok()?;
    } else {
        domain
            .add_constraint(C::LowerBound {
                var,
                bound: value.checked_add(delta)?,
            })
            .ok()?;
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
    let guards: Vec<_> = machine
        .transitions
        .iter()
        .map(|t| {
            let mut guard = top.clone();
            for expr in &t.guards {
                constrain(&mut guard, &crate::lifecycle_guard::predicate(expr)?)?;
            }
            Some(guard)
        })
        .collect::<Option<_>>()?;
    if guards.iter().all(|g| g.semantically_eq(&top)) {
        return Some(Vec::new());
    }
    let mut at: BTreeMap<&str, OctagonDomain> = machine
        .initial
        .iter()
        .map(|n| (n.as_str(), top.clone()))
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
                let next = if let Some(prev) = at.get(t.to.as_str()) {
                    let joined = prev.join(&after).ok()?;
                    if prev.semantically_eq(&joined) {
                        continue;
                    }
                    prev.widen(&joined).ok()?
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
        let (mut possible, mut reachable_origin) = (false, false);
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
