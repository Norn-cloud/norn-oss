use super::expr::{Compare, Node};
use std::collections::{BTreeMap, BTreeSet};

const MAX_DISJUNCTS: usize = 256;
const MAX_CONSTRAINTS: usize = 4_096;
pub(crate) const BUDGET: &str = "linear work budget exhausted";

pub(crate) fn spend(work: &mut u64, units: usize) -> Result<(), String> {
    let units = u64::try_from(units).unwrap_or(u64::MAX);
    *work = work.checked_sub(units).ok_or_else(|| BUDGET.to_owned())?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Affine {
    pub(crate) constant: i128,
    pub(crate) terms: BTreeMap<usize, i128>,
}

fn overflow() -> String {
    "linear arithmetic overflow".to_owned()
}

impl Affine {
    fn constant(value: i128) -> Self {
        Self {
            constant: value,
            terms: BTreeMap::new(),
        }
    }

    fn add_scaled(&self, other: &Self, factor: i128) -> Result<Self, String> {
        let mut result = self.clone();
        result.constant = other
            .constant
            .checked_mul(factor)
            .and_then(|value| value.checked_add(result.constant))
            .ok_or_else(overflow)?;
        for (slot, coefficient) in &other.terms {
            let value = coefficient
                .checked_mul(factor)
                .and_then(|value| value.checked_add(result.terms.get(slot).copied().unwrap_or(0)))
                .ok_or_else(overflow)?;
            if value == 0 {
                result.terms.remove(slot);
            } else {
                result.terms.insert(*slot, value);
            }
        }
        Ok(result)
    }

    fn scale(&self, factor: i128) -> Result<Self, String> {
        Self::default().add_scaled(self, factor)
    }

    fn shift(&self, delta: i128) -> Result<Self, String> {
        self.add_scaled(&Self::constant(delta), 1)
    }

    fn reduce(mut self) -> Self {
        let divisor = self
            .terms
            .values()
            .fold(gcd(0, self.constant.unsigned_abs()), |acc, value| {
                gcd(acc, value.unsigned_abs())
            });
        if divisor > 1 {
            for value in self.terms.values_mut() {
                *value = value.checked_div(divisor).unwrap_or(*value);
            }
            self.constant = self.constant.checked_div(divisor).unwrap_or(self.constant);
        }
        self
    }

    fn tighten(mut self) -> Self {
        let divisor = self
            .terms
            .values()
            .fold(0_i128, |acc, value| gcd(acc, value.unsigned_abs()));
        if divisor > 1 {
            for value in self.terms.values_mut() {
                *value = value.checked_div(divisor).unwrap_or(*value);
            }
            self.constant = ceil_div(self.constant, divisor).unwrap_or(self.constant);
        }
        self
    }
}

fn gcd(left: i128, right: u128) -> i128 {
    let (mut a, mut b) = (left.unsigned_abs(), right);
    while b != 0 {
        let rest = a.checked_rem(b).unwrap_or(0);
        a = b;
        b = rest;
    }
    i128::try_from(a).unwrap_or(1)
}

fn ceil_div(value: i128, divisor: i128) -> Option<i128> {
    let quotient = value.checked_div_euclid(divisor)?;
    if value.checked_rem_euclid(divisor)? == 0 {
        Some(quotient)
    } else {
        quotient.checked_add(1)
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    Infeasible,
    Open,
}

pub(crate) fn decide(constraints: &BTreeSet<Affine>, work: &mut u64) -> Result<Decision, String> {
    spend(work, constraints.len())?;
    let mut current: BTreeSet<Affine> = constraints.iter().cloned().map(Affine::reduce).collect();
    loop {
        spend(work, current.len().saturating_add(1))?;
        if current
            .iter()
            .any(|constraint| constraint.terms.is_empty() && constraint.constant > 0)
        {
            return Ok(Decision::Infeasible);
        }
        let variables: BTreeSet<usize> = current
            .iter()
            .flat_map(|constraint| constraint.terms.keys().copied())
            .collect();
        let Some(variable) = variables.into_iter().min_by_key(|slot| {
            let (mut positive, mut negative) = (0_usize, 0_usize);
            for constraint in &current {
                match constraint.terms.get(slot).copied().unwrap_or(0).signum() {
                    1 => positive = positive.saturating_add(1),
                    -1 => negative = negative.saturating_add(1),
                    _ => {}
                }
            }
            positive.saturating_mul(negative)
        }) else {
            return Ok(Decision::Open);
        };
        let mut next = BTreeSet::new();
        let (mut positive, mut negative) = (Vec::new(), Vec::new());
        for constraint in current {
            let coefficient = constraint.terms.get(&variable).copied().unwrap_or(0);
            match coefficient.cmp(&0) {
                std::cmp::Ordering::Greater => positive.push((coefficient, constraint)),
                std::cmp::Ordering::Less => negative.push((coefficient, constraint)),
                std::cmp::Ordering::Equal => {
                    next.insert(constraint);
                }
            }
        }
        for (p, upper) in &positive {
            for (n, lower) in &negative {
                spend(work, upper.terms.len().saturating_add(lower.terms.len()))?;
                let combined = upper
                    .scale(n.checked_neg().ok_or_else(overflow)?)?
                    .add_scaled(lower, *p)?;
                next.insert(combined.reduce());
                if next.len() > MAX_CONSTRAINTS {
                    return Err("elimination constraint budget".into());
                }
            }
        }
        current = next;
    }
}

pub(crate) fn unsatisfiable(formula: &Dnf, work: &mut u64) -> Result<bool, String> {
    for disjunct in formula {
        if decide(disjunct, work)? == Decision::Open {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{Affine, BTreeMap, dnf, unsatisfiable};
    use crate::obligations::explicit::expr::{Type, compile};

    fn decide(source: &str) -> bool {
        let symbols = BTreeMap::from([("x".to_owned(), 0), ("y".to_owned(), 1)]);
        let node = compile(source, &symbols, Type::Bool).expect(source);
        let substitution = BTreeMap::from([
            (
                0,
                Affine {
                    constant: 0,
                    terms: BTreeMap::from([(0, 1)]),
                },
            ),
            (
                1,
                Affine {
                    constant: 0,
                    terms: BTreeMap::from([(1, 1)]),
                },
            ),
        ]);
        let mut work = u64::MAX;
        unsatisfiable(&dnf(&node, false, &substitution).expect(source), &mut work).expect(source)
    }

    #[test]
    fn decides_linear_integer_feasibility() {
        assert!(decide("x < y and y < x"));
        assert!(decide("x == y + 1 and x == y"));
        assert!(
            decide("x > 0 and x < 1"),
            "no integer strictly between 0 and 1"
        );
        assert!(
            decide("x + x == 1"),
            "parity: 2x = 1 has no integer solution"
        );
        assert!(decide("not(x <= y or x > y)"));
        assert!(!decide("x <= y"));
        assert!(!decide("x != y and x + y == 4"));
        assert!(!decide("(x > 3 and y < 2) or x == y"));
    }
}
