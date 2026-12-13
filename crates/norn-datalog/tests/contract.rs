//! Shared Datalog contract regression tests.

#![allow(clippy::expect_used, reason = "bounded contract fixtures fail fast")]

use norn_datalog::{
    Atom, Budget, Code, Literal, Mode, Predicate, Program, RelationKind, Rule, Term, Version,
    validate,
};

fn atom(predicate: &str, variables: &[&str]) -> Atom {
    Atom {
        predicate: predicate.to_owned(),
        terms: variables
            .iter()
            .map(|name| Term::Variable((*name).to_owned()))
            .collect(),
    }
}

fn rule(id: &str, head: &str, positive: &[&str], negative: &[&str]) -> Rule {
    Rule {
        id: id.to_owned(),
        mode: Mode::Validation,
        head: atom(head, &["x"]),
        body: positive
            .iter()
            .map(|name| Literal::Positive(atom(name, &["x"])))
            .chain(
                negative
                    .iter()
                    .map(|name| Literal::Negative(atom(name, &["x"]))),
            )
            .collect(),
    }
}

fn program(inputs: &[&str], derived: &[&str], rules: Vec<Rule>) -> Program {
    Program {
        version: Version::V1,
        predicates: inputs
            .iter()
            .map(|name| (name, RelationKind::Input))
            .chain(derived.iter().map(|name| (name, RelationKind::Derived)))
            .map(|(name, kind)| Predicate {
                name: (*name).to_owned(),
                arity: 1,
                kind,
            })
            .collect(),
        rules,
    }
}

#[test]
fn signed_recursion_agrees_with_cycle_model() {
    use norn_testkit::hegel::{Hegel, generators};
    Hegel::new(|tc| {
        let width = tc.draw(generators::integers::<usize>().min_value(1).max_value(12));
        let back = tc.draw(generators::booleans());
        let names: Vec<_> = (0..width).map(|i| format!("p{i}")).collect();
        let refs: Vec<_> = names.iter().map(String::as_str).collect();
        let mut previous = if back {
            *refs.last().expect("nonempty")
        } else {
            "seed"
        };
        let mut rules = Vec::new();
        let mut negative = false;
        for &name in &refs {
            let neg = tc.draw(generators::booleans());
            negative |= neg;
            rules.push(if neg {
                rule(name, name, &["seed"], &[previous])
            } else {
                rule(name, name, &[previous], &[])
            });
            previous = name;
        }
        let mut subject = program(&["seed"], &refs, rules);
        let plan = validate(&subject, Budget::default());
        assert_eq!(plan.is_err(), back && negative);
        if let Err(d) = &plan {
            assert_eq!(d.code, Code::RecursionThroughNegation);
        }
        subject.rules.reverse();
        subject.predicates.reverse();
        assert_eq!(validate(&subject, Budget::default()).is_ok(), plan.is_ok());
    })
    .run();
}
