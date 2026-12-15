//! Linear DNF lowering and feasibility facade backed by [`crate::obligations::solver`].

use std::collections::{BTreeMap, BTreeSet};

pub(crate) use super::super::solver::{Affine, Decision, decide_conjunction};
use super::expr::{Compare, Node};

const MAX_DISJUNCTS: usize = 256;

pub(crate) fn affine(
    node: &Node,
    substitution: &BTreeMap<usize, Affine>,
) -> Result<Affine, String> {
    match node {
        Node::Int(value) => Ok(Affine::constant(*value)),
        Node::Slot(slot) => substitution
            .get(slot)
            .cloned()
            .ok_or_else(|| "unbound linear slot".into()),
        Node::Neg(inner) => affine(inner, substitution)?.scale(-1),
        Node::Sum(left, right, subtract) => affine(left, substitution)?.add_scaled(
            &affine(right, substitution)?,
            if *subtract { -1 } else { 1 },
        ),
        Node::Bool(_) | Node::Not(_) | Node::Compare(..) | Node::Logic(..) => {
            Err("a Boolean where a number was expected".into())
        }
    }
}

pub(crate) type Dnf = Vec<BTreeSet<Affine>>;

fn product(left: &Dnf, right: &Dnf) -> Result<Dnf, String> {
    let mut result = Vec::new();
    for a in left {
        for b in right {
            if result.len() >= MAX_DISJUNCTS {
                return Err("disjunctive normal form budget".into());
            }
            result.push(a.union(b).cloned().collect());
        }
    }
    Ok(result)
}

fn union(mut left: Dnf, right: Dnf) -> Result<Dnf, String> {
    left.extend(right);
    if left.len() > MAX_DISJUNCTS {
        return Err("disjunctive normal form budget".into());
    }
    Ok(left)
}

fn one(constraint: Affine) -> Dnf {
    vec![BTreeSet::from([constraint.tighten()])]
}

fn comparison(operator: Compare, negate: bool, difference: &Affine) -> Result<Dnf, String> {
    let le = || Ok::<_, String>(one(difference.clone()));
    let lt = || Ok::<_, String>(one(difference.shift(1)?));
    let ge = || Ok::<_, String>(one(difference.scale(-1)?));
    let gt = || Ok::<_, String>(one(difference.scale(-1)?.shift(1)?));
    let eq = || product(&le()?, &ge()?);
    let ne = || union(lt()?, gt()?);
    match (operator, negate) {
        (Compare::Le, false) | (Compare::Gt, true) => le(),
        (Compare::Lt, false) | (Compare::Ge, true) => lt(),
        (Compare::Ge, false) | (Compare::Lt, true) => ge(),
        (Compare::Gt, false) | (Compare::Le, true) => gt(),
        (Compare::Eq, false) | (Compare::Ne, true) => eq(),
        (Compare::Ne, false) | (Compare::Eq, true) => ne(),
    }
}

pub(crate) fn dnf_cost(node: &Node, negate: bool) -> usize {
    let (disjuncts, width) = shape(node, negate);
    disjuncts.saturating_mul(width.saturating_add(1))
}

fn shape(node: &Node, negate: bool) -> (usize, usize) {
    match node {
        Node::Bool(_) => (1, 0),
        Node::Not(inner) => shape(inner, !negate),
        Node::Logic(conjunction, items) => {
            let parts: Vec<(usize, usize)> = items.iter().map(|item| shape(item, negate)).collect();
            if *conjunction == negate {
                (
                    parts.iter().fold(0, |sum, part| sum.saturating_add(part.0)),
                    parts.iter().map(|part| part.1).max().unwrap_or(0),
                )
            } else {
                (
                    parts
                        .iter()
                        .fold(1, |product, part| product.saturating_mul(part.0)),
                    parts.iter().fold(0, |sum, part| sum.saturating_add(part.1)),
                )
            }
        }
        Node::Compare(_, left, right) => {
            let (l, r) = (shape(left, false), shape(right, false));
            (
                l.0.saturating_mul(r.0).saturating_mul(4).max(2),
                l.1.saturating_add(r.1).saturating_add(2),
            )
        }
        Node::Int(_) | Node::Slot(_) | Node::Neg(_) | Node::Sum(..) => (1, 1),
    }
}

pub(crate) fn dnf(
    node: &Node,
    negate: bool,
    substitution: &BTreeMap<usize, Affine>,
) -> Result<Dnf, String> {
    match node {
        Node::Bool(flag) => Ok(if *flag == negate {
            Vec::new()
        } else {
            vec![BTreeSet::new()]
        }),
        Node::Not(inner) => dnf(inner, !negate, substitution),
        Node::Logic(conjunction, items) => {
            let mut result: Dnf = if *conjunction == negate {
                Vec::new()
            } else {
                vec![BTreeSet::new()]
            };
            for item in items {
                let part = dnf(item, negate, substitution)?;
                result = if *conjunction == negate {
                    union(result, part)?
                } else {
                    product(&result, &part)?
                };
            }
            Ok(result)
        }
        Node::Compare(operator, left, right) => {
            let numeric = affine(left, substitution)
                .and_then(|l| affine(right, substitution).and_then(|r| l.add_scaled(&r, -1)));
            if let Ok(difference) = numeric {
                return comparison(*operator, negate, &difference);
            }
            let equal = matches!(operator, Compare::Eq) != negate;
            if !matches!(operator, Compare::Eq | Compare::Ne) {
                return Err("ordering of Booleans".into());
            }
            let (l, nl) = (
                dnf(left, false, substitution)?,
                dnf(left, true, substitution)?,
            );
            let (r, nr) = (
                dnf(right, false, substitution)?,
                dnf(right, true, substitution)?,
            );
            if equal {
                union(product(&l, &r)?, product(&nl, &nr)?)
            } else {
                union(product(&l, &nr)?, product(&nl, &r)?)
            }
        }
        Node::Int(_) | Node::Slot(_) | Node::Neg(_) | Node::Sum(..) => {
            Err("a number where a Boolean was expected".into())
        }
    }
}

pub(crate) fn unsatisfiable(formula: &Dnf, work: &mut u64) -> Result<bool, String> {
    for disjunct in formula {
        if decide_conjunction(disjunct, work)? == Decision::Open {
            return Ok(false);
        }
    }
    Ok(true)
}
