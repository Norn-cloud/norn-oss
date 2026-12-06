//! Least fixed point of finite label sets propagated along directed edges.
//! A node receives the union of its seeds and every predecessor's labels.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Atom, Budget, Diagnostic, ExecBudget, Facts, Literal, Mode, Predicate, Program, RelationKind,
    Rule, Term, Value, Version, evaluate,
};

fn atom(name: &str, a: &str, b: &str) -> Atom {
    Atom {
        predicate: name.into(),
        terms: [a, b].map(|name| Term::Variable(name.into())).to_vec(),
    }
}

fn program() -> Program {
    let derived = atom("carries", "node", "label");
    Program {
        version: Version::V1,
        predicates: ["seed", "edge", "carries"]
            .map(|name| Predicate {
                name: name.into(),
                arity: 2,
                kind: if name == "carries" {
                    RelationKind::Derived
                } else {
                    RelationKind::Input
                },
            })
            .to_vec(),
        rules: vec![
            Rule {
                id: "seed.labels".into(),
                mode: Mode::Entailment,
                head: derived.clone(),
                body: vec![Literal::Positive(atom("seed", "node", "label"))],
            },
            Rule {
                id: "inherit.labels".into(),
                mode: Mode::Entailment,
                head: derived,
                body: vec![
                    Literal::Positive(atom("carries", "source", "label")),
                    Literal::Positive(atom("edge", "source", "node")),
                ],
            },
        ],
    }
}

/// Compute each reachable node's labels. Input, derived facts and join work share
/// the caller's execution budget. A refused evaluation returns no partial result.
///
/// # Errors
/// Returns the evaluator's diagnostic for malformed input or resource exhaustion.
pub fn propagate<'a>(
    seeds: impl IntoIterator<Item = (&'a str, &'a str)>,
    edges: impl IntoIterator<Item = (&'a str, &'a str)>,
    budget: ExecBudget,
) -> Result<BTreeMap<String, BTreeSet<String>>, Diagnostic> {
    let mut remaining = budget.max_input_facts;
    let mut bytes = budget.max_text_bytes;
    let mut collect = |(a, b): (&str, &str)| {
        let refused = || crate::validate::refusal(crate::Code::BudgetExhausted, None, None);
        remaining = remaining.checked_sub(1).ok_or_else(refused)?;
        bytes = bytes
            .checked_sub(a.len())
            .and_then(|n| n.checked_sub(b.len()))
            .ok_or_else(refused)?;
        Ok::<_, Diagnostic>(vec![Value::Text(a.into()), Value::Text(b.into())])
    };
    let facts = Facts::from([
        (
            "seed".into(),
            seeds
                .into_iter()
                .map(&mut collect)
                .collect::<Result<_, _>>()?,
        ),
        (
            "edge".into(),
            edges.into_iter().map(collect).collect::<Result<_, _>>()?,
        ),
    ]);
    let result = evaluate(&program(), &facts, Budget::default(), budget)?;
    let mut labels = BTreeMap::<String, BTreeSet<String>>::new();
    for row in result.tuples("carries") {
        let [Value::Text(node), Value::Text(label)] = row.as_slice() else {
            return Err(crate::validate::refusal(
                crate::Code::ExecutorInvariant,
                None,
                None,
            ));
        };
        labels
            .entry(node.clone())
            .or_default()
            .insert(label.clone());
    }
    Ok(labels)
}
