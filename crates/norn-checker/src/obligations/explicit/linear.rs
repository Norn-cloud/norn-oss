#![doc = " Linear DNF lowering and feasibility facade backed by [`crate::obligations::solver`]."]

use std::collections::{BTreeMap, BTreeSet};

pub(crate) use super::super::solver::Affine;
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
        Node::Scale(factor, inner) => affine(inner, substitution)?.scale(*factor),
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

fn directly_contradicts(existing: &BTreeSet<Affine>, candidate: &Affine) -> bool {
    if candidate.is_infeasible_constant() {
        return true;
    }
    if candidate.terms.is_empty() {
        return false;
    }
    let Ok(neg_cand) = candidate.scale(-1) else {
        return false;
    };
    existing.iter().any(|other| {
        other.terms == neg_cand.terms
            && candidate
                .constant
                .checked_add(other.constant)
                .is_some_and(|sum| sum > 0)
    })
}

fn product(left: &Dnf, right: &Dnf, prune: bool) -> Result<Dnf, String> {
    if left.is_empty() || right.is_empty() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for a in left {
        for b in right {
            if prune && b.iter().any(|c| directly_contradicts(a, c)) {
                continue;
            }
            if result.len() >= MAX_DISJUNCTS {
                return Err("disjunctive normal form budget".into());
            }
            let merged: BTreeSet<Affine> = a.union(b).cloned().collect();
            if !prune || !result.contains(&merged) {
                result.push(merged);
            }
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

fn one(constraint: Affine, prune: bool) -> Dnf {
    let tightened = constraint.tighten();
    if prune {
        if tightened.is_infeasible_constant() {
            return Vec::new();
        }
        if tightened.terms.is_empty() {
            return vec![BTreeSet::new()];
        }
    }
    vec![BTreeSet::from([tightened])]
}

pub(crate) fn comparison(
    operator: Compare,
    negate: bool,
    difference: &Affine,
    prune: bool,
) -> Result<Dnf, String> {
    let le = || Ok::<_, String>(one(difference.clone(), prune));
    let lt = || Ok::<_, String>(one(difference.shift(1)?, prune));
    let ge = || Ok::<_, String>(one(difference.scale(-1)?, prune));
    let gt = || Ok::<_, String>(one(difference.scale(-1)?.shift(1)?, prune));
    let eq = || product(&le()?, &ge()?, prune);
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

pub(crate) fn dnf_pruned(
    node: &Node,
    negate: bool,
    substitution: &BTreeMap<usize, Affine>,
) -> Result<Dnf, String> {
    dnf_inner(node, negate, substitution, true)
}

pub(crate) fn product_dnf(left: &Dnf, right: &Dnf, prune: bool) -> Result<Dnf, String> {
    product(left, right, prune)
}

pub(crate) fn union_dnf(left: Dnf, right: Dnf) -> Result<Dnf, String> {
    union(left, right)
}

fn dnf_inner(
    node: &Node,
    negate: bool,
    substitution: &BTreeMap<usize, Affine>,
    prune: bool,
) -> Result<Dnf, String> {
    match node {
        Node::Bool(flag) => Ok(if *flag == negate {
            Vec::new()
        } else {
            vec![BTreeSet::new()]
        }),
        Node::Not(inner) => dnf_inner(inner, !negate, substitution, prune),
        Node::Logic(conjunction, items) => {
            let mut result: Dnf = if *conjunction == negate {
                Vec::new()
            } else {
                vec![BTreeSet::new()]
            };
            for item in items {
                let part = dnf_inner(item, negate, substitution, prune)?;
                result = if *conjunction == negate {
                    union(result, part)?
                } else {
                    let next = product(&result, &part, prune)?;
                    if prune && next.is_empty() {
                        return Ok(Vec::new());
                    }
                    next
                };
            }
            Ok(result)
        }
        Node::Compare(operator, left, right) => {
            let numeric = affine(left, substitution)
                .and_then(|l| affine(right, substitution).and_then(|r| l.add_scaled(&r, -1)));
            if let Ok(difference) = numeric {
                return comparison(*operator, negate, &difference, prune);
            }
            let equal = matches!(operator, Compare::Eq) != negate;
            if !matches!(operator, Compare::Eq | Compare::Ne) {
                return Err("ordering of Booleans".into());
            }
            let (l, nl) = (
                dnf_inner(left, false, substitution, prune)?,
                dnf_inner(left, true, substitution, prune)?,
            );
            let (r, nr) = (
                dnf_inner(right, false, substitution, prune)?,
                dnf_inner(right, true, substitution, prune)?,
            );
            if equal {
                union(product(&l, &r, prune)?, product(&nl, &nr, prune)?)
            } else {
                union(product(&l, &nr, prune)?, product(&nl, &r, prune)?)
            }
        }
        Node::Int(_) | Node::Slot(_) | Node::Neg(_) | Node::Scale(..) | Node::Sum(..) => {
            Err("a number where a Boolean was expected".into())
        }
    }
}
