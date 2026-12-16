#![doc = " Shared Datalog contract regression tests."]
#![allow(clippy::expect_used, reason = "bounded contract fixtures fail fast")]

use norn_datalog::{
    Atom, Budget, Code, Literal, Mode, Predicate, Program, RelationKind, Rule, Term, Version,
    validate,
};

#[test]
fn signed_recursion_agrees_with_cycle_model() {
    use norn_testkit::hegel::{Hegel, generators};
    let atom = |p: &str| Atom {
        predicate: p.to_owned(),
        terms: vec![Term::Variable("x".to_owned())],
    };
    Hegel::new(|tc| {
        let width = tc.draw(generators::integers::<usize>().min_value(1).max_value(12));
        let back = tc.draw(generators::booleans());
        let names: Vec<_> = (0..width).map(|i| format!("p{i}")).collect();
        let mut previous = if back {
            names.last().expect("nonempty").as_str()
        } else {
            "seed"
        };
        let mut rules = Vec::with_capacity(width);
        let mut negative = false;
        for name in &names {
            let neg = tc.draw(generators::booleans());
            negative |= neg;
            let body = if neg {
                vec![
                    Literal::Positive(atom("seed")),
                    Literal::Negative(atom(previous)),
                ]
            } else {
                vec![Literal::Positive(atom(previous))]
            };
            rules.push(Rule {
                id: name.clone(),
                mode: Mode::Validation,
                head: atom(name),
                body,
            });
            previous = name.as_str();
        }
        let predicates = std::iter::once(("seed", RelationKind::Input))
            .chain(names.iter().map(|n| (n.as_str(), RelationKind::Derived)))
            .map(|(n, kind)| Predicate {
                name: n.to_owned(),
                arity: 1,
                kind,
            })
            .collect();
        let mut subject = Program {
            version: Version::V1,
            predicates,
            rules,
        };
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
