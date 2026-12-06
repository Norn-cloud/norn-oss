//! Shared Datalog contract regression tests.

#![allow(clippy::expect_used, reason = "bounded contract fixtures fail fast")]

use norn_datalog::{
    Atom, Budget, Code, Literal, Mode, Predicate, Program, RelationKind, Rule, Term, Version,
    overlap, validate,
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

fn code(program: &Program) -> Code {
    validate(program, Budget::default())
        .expect_err("program must be refused")
        .code
}

#[test]
fn positive_mutual_recursion_is_admitted_in_one_component() {
    let program = program(
        &["seed"],
        &["a", "b"],
        vec![
            rule("a.seed", "a", &["seed"], &[]),
            rule("a.b", "a", &["b"], &[]),
            rule("b.a", "b", &["a"], &[]),
        ],
    );
    let plan = validate(&program, Budget::default()).expect("finite positive recursion");
    let component = plan
        .groups
        .iter()
        .find(|group| group.predicates == ["a", "b"])
        .expect("mutual SCC");
    assert!(component.recursive);
    assert_eq!(component.stratum, 0);
}

#[test]
fn stratified_negation_uses_minimum_strata_and_body_order_does_not_bind() {
    let mut program = program(
        &["seed", "held"],
        &["clear", "result"],
        vec![
            rule("clear", "clear", &["seed"], &["held"]),
            rule("result", "result", &["seed"], &["clear"]),
        ],
    );
    for rule in &mut program.rules {
        rule.body.reverse();
    }
    let plan = validate(&program, Budget::default()).expect("stratified negation");
    let strata: Vec<_> = plan
        .groups
        .iter()
        .map(|group| (group.predicates.clone(), group.stratum))
        .collect();
    assert_eq!(
        strata,
        vec![
            (vec!["held".to_owned()], 0),
            (vec!["seed".to_owned()], 0),
            (vec!["clear".to_owned()], 1),
            (vec!["result".to_owned()], 2)
        ]
    );
}

#[test]
fn unbound_head_and_negative_variables_are_refused() {
    let mut head = rule("invent", "out", &["seed"], &[]);
    head.head = atom("out", &["fresh"]);
    assert_eq!(
        code(&program(&["seed"], &["out"], vec![head])),
        Code::UnsafeHeadVariable
    );
    let mut negative = rule("absent", "out", &["seed"], &[]);
    negative
        .body
        .push(Literal::Negative(atom("other", &["unbound"])));
    assert_eq!(
        code(&program(&["seed", "other"], &["out"], vec![negative])),
        Code::UnsafeNegativeVariable
    );
}

#[test]
fn duplicate_ids_signatures_arity_and_undefined_symbols_are_refused() {
    let valid = program(
        &["seed"],
        &["out"],
        vec![rule("out", "out", &["seed"], &[])],
    );
    let mut duplicate = valid.clone();
    duplicate.rules.extend(valid.rules.clone());
    assert_eq!(code(&duplicate), Code::DuplicateRuleId);
    let mut duplicate = valid.clone();
    duplicate.predicates.extend(valid.predicates.clone());
    assert_eq!(code(&duplicate), Code::DuplicatePredicate);
    let mut mismatch = valid;
    mismatch.rules.first_mut().expect("rule").head.terms.clear();
    assert_eq!(code(&mismatch), Code::ArityMismatch);
    let missing = program(&[], &["out"], vec![rule("out", "out", &["missing"], &[])]);
    assert_eq!(code(&missing), Code::UndefinedPredicate);
    let unproduced = program(&[], &["out"], vec![]);
    assert_eq!(code(&unproduced), Code::UndefinedPredicate);
    let input_head = program(&["seed"], &[], vec![rule("seed", "seed", &["seed"], &[])]);
    assert_eq!(code(&input_head), Code::InputInHead);
}

#[test]
fn declaration_and_clause_permutations_preserve_sccs_and_strata() {
    let original = overlap::declared_metadata_v1();
    let expected = validate(&original, Budget::default()).expect("pack");
    let mut permuted = original;
    permuted.predicates.reverse();
    permuted.rules.reverse();
    for rule in &mut permuted.rules {
        rule.body.reverse();
    }
    assert_eq!(
        validate(&permuted, Budget::default()).expect("permuted pack"),
        expected
    );
}
