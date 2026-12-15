//! Divergence witnesses: two mapped records that are provably the same object
//! and give one property two values.

use std::collections::{BTreeMap, BTreeSet};

use super::chase::{ChaseBudget, ChaseError, ChaseOutcome, Conflict, Fact, Value, chase};
use super::theory::{Atom, Dependency, Egd, RuleOrigin, Term, Theory};

/// One mapped record with property values as canonical JSON text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedObservation {
    /// The produced object's type.
    pub object_type: String,
    /// The produced object's key.
    pub key: String,
    /// Observed property values (canonical JSON text).
    pub values: BTreeMap<String, String>,
}

/// A declared business key of a canon type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonKey {
    /// The type.
    pub type_name: String,
    /// The key name.
    pub key: String,
    /// The key's properties.
    pub properties: Vec<String>,
}

/// How the two observations of a divergence are the same object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WitnessIdentity {
    /// Both records have the same object type and key.
    SameObjectKey,
    /// Both records agree on every property of this declared key (`type_name`, key name).
    SharedKey(String, String),
}

/// Two observations, by index, that are one object with two values for `type_name.property`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divergence {
    /// The target type.
    pub type_name: String,
    /// The target property.
    pub property: String,
    /// How identity was established.
    pub identity: WitnessIdentity,
    /// The first observation and its value.
    pub left: (usize, String),
    /// The second observation and its value.
    pub right: (usize, String),
}

fn origin(rule: &str) -> RuleOrigin {
    RuleOrigin {
        artifact_id: None,
        pointer: format!("/{rule}"),
    }
}

fn atom(relation: &str, object: &str, value: &str) -> Atom {
    Atom {
        relation: relation.to_owned(),
        terms: vec![Term::Var(object.to_owned()), Term::Var(value.to_owned())],
    }
}

fn shared_key(
    keys: &[CanonKey],
    rules: &BTreeSet<&str>,
    a: &MappedObservation,
    b: &MappedObservation,
) -> Option<WitnessIdentity> {
    keys.iter().find_map(|key| {
        let id = format!("key:{}/{}", key.type_name, key.key);
        let matches = BTreeSet::contains(rules, id.as_str())
            && key
                .properties
                .iter()
                .all(|p| a.values.get(p).is_some_and(|v| b.values.get(p) == Some(v)));
        matches.then(|| WitnessIdentity::SharedKey(key.type_name.clone(), key.key.clone()))
    })
}

/// Every divergence among `observations` under the canon `keys`, at most one per `(object, property)`.
///
/// # Errors
/// A budget refusal, or [`ChaseError::Internal`] for a conflict with no two-record explanation.
pub fn find_divergences(
    observations: &[MappedObservation],
    keys: &[CanonKey],
    budget: ChaseBudget,
) -> Result<Vec<Divergence>, ChaseError> {
    let mut objects: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let mut facts = Vec::new();
    let mut owner = Vec::new();
    for (index, obs) in observations.iter().enumerate() {
        let next = objects.len();
        let object = *objects
            .entry((obs.object_type.as_str(), obs.key.as_str()))
            .or_insert(next);
        for (property, value) in &obs.values {
            facts.push(Fact {
                relation: format!("{}#{property}", obs.object_type),
                values: vec![Value::Null(object), Value::Const(value.clone())],
            });
            owner.push(index);
        }
    }
    let key_rules: Vec<Dependency> = keys.iter().map(key_egd).collect();
    let properties: BTreeSet<&str> = facts.iter().map(|f| f.relation.as_str()).collect();
    let mut found = Vec::new();
    for property in properties {
        let mut theory = Theory {
            dependencies: key_rules.clone(),
        };
        theory.dependencies.push(functional(property));
        let mut inputs = facts.clone();
        let mut owners = owner.clone();
        while let ChaseOutcome::Conflict(conflict) = chase(&theory, &inputs, budget)? {
            let (left, left_owner, right, right_owner) =
                explaining_pair(&conflict, property, &inputs, &owners)?;
            let (Some(lf), Some(rf)) = (inputs.get(left), inputs.get(right)) else {
                return Err(unexplained(property));
            };
            let identity = if lf.values.first() == rf.values.first() {
                WitnessIdentity::SameObjectKey
            } else {
                let (Some(a), Some(b)) =
                    (observations.get(left_owner), observations.get(right_owner))
                else {
                    return Err(unexplained(property));
                };
                let rule_set: BTreeSet<&str> = conflict.rules.iter().map(String::as_str).collect();
                shared_key(keys, &rule_set, a, b).ok_or_else(|| unexplained(property))?
            };
            let (type_name, name) = property.split_once('#').unwrap_or((property, ""));
            let val = |fact: &Fact| match fact.values.get(1) {
                Some(Value::Const(text)) => text.clone(),
                Some(Value::Null(_)) | None => String::new(),
            };
            found.push(Divergence {
                type_name: type_name.to_owned(),
                property: name.to_owned(),
                identity,
                left: (left_owner, val(lf)),
                right: (right_owner, val(rf)),
            });
            inputs.remove(right);
            owners.remove(right);
        }
    }
    Ok(found)
}

fn explains_witness(
    witness: &[Fact],
    by_fact: &BTreeMap<&Fact, Vec<(usize, usize)>>,
    pair: [usize; 2],
) -> bool {
    witness.iter().all(|fact| {
        by_fact
            .get(fact)
            .is_some_and(|holders| holders.iter().any(|(_, o)| *o == pair[0] || *o == pair[1]))
    })
}

fn explaining_pair(
    conflict: &Conflict,
    property: &str,
    inputs: &[Fact],
    owners: &[usize],
) -> Result<(usize, usize, usize, usize), ChaseError> {
    let reported: Vec<&Fact> = conflict
        .witness
        .iter()
        .filter(|f| f.relation == property)
        .collect();
    let &[first, second] = reported.as_slice() else {
        return Err(unexplained(property));
    };
    let mut by_fact: BTreeMap<&Fact, Vec<(usize, usize)>> = BTreeMap::new();
    for (idx, (fact, &own)) in inputs.iter().zip(owners).enumerate() {
        by_fact.entry(fact).or_default().push((idx, own));
    }
    let left_holders = by_fact.get(first).map_or(&[][..], Vec::as_slice);
    let right_holders = by_fact.get(second).map_or(&[][..], Vec::as_slice);
    for &(left, left_owner) in left_holders {
        for &(right, right_owner) in right_holders {
            if left_owner != right_owner
                && explains_witness(&conflict.witness, &by_fact, [left_owner, right_owner])
            {
                return Ok((left, left_owner, right, right_owner));
            }
        }
    }
    Err(unexplained(property))
}

fn unexplained(property: &str) -> ChaseError {
    ChaseError::Internal(format!(
        "a conflict on {property} has no two-record witness"
    ))
}

fn functional(relation: &str) -> Dependency {
    Dependency::Egd(Egd {
        id: format!("functional:{relation}"),
        origin: origin(relation),
        body: vec![atom(relation, "o", "v1"), atom(relation, "o", "v2")],
        left: Term::Var("v1".to_owned()),
        right: Term::Var("v2".to_owned()),
    })
}

fn key_egd(key: &CanonKey) -> Dependency {
    let mut body = Vec::with_capacity(key.properties.len().saturating_mul(2));
    for (index, property) in key.properties.iter().enumerate() {
        let rel = format!("{}#{property}", key.type_name);
        let var = format!("k{index}");
        body.push(atom(&rel, "o1", &var));
        body.push(atom(&rel, "o2", &var));
    }
    let id = format!("key:{}/{}", key.type_name, key.key);
    Dependency::Egd(Egd {
        origin: origin(&id),
        id,
        body,
        left: Term::Var("o1".to_owned()),
        right: Term::Var("o2".to_owned()),
    })
}
