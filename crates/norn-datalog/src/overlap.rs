use crate::{Atom, Literal, Mode, Predicate, Program, RelationKind, Rule, Term, Value, Version};

#[must_use]
pub fn declared_metadata_v1() -> Program {
    let mut predicates: Vec<_> = [("extends", 3), ("field", 6), ("link", 8)]
        .into_iter()
        .map(|(name, arity)| Predicate {
            name: name.to_owned(),
            arity,
            kind: RelationKind::Input,
        })
        .collect();
    for (name, arity) in [
        ("ancestor", 3),
        ("inheritance_cycle", 2),
        ("member_collision", 3),
        ("cardinality_widening", 4),
    ] {
        predicates.push(Predicate {
            name: name.to_owned(),
            arity,
            kind: RelationKind::Derived,
        });
    }
    let mut rules = structural_rules();
    rules.extend(cardinality_rules());
    Program {
        version: Version::V1,
        predicates,
        rules,
    }
}

#[doc = " Canonical validation rule ID for registered inheritance cycles."]
pub const REGISTERED_INHERITANCE_CYCLE_RULE_ID: &str = "registered.inheritance.cycle";

#[must_use]
pub fn registered_inheritance_step_v1() -> Program {
    Program {
        version: Version::V1,
        predicates: [
            ("query_root", 2, RelationKind::Input),
            ("frontier", 2, RelationKind::Input),
            ("extends", 3, RelationKind::Input),
            ("next", 2, RelationKind::Derived),
            ("inheritance_cycle", 2, RelationKind::Derived),
        ]
        .into_iter()
        .map(|(name, arity, kind)| Predicate {
            name: name.to_owned(),
            arity,
            kind,
        })
        .collect(),
        rules: vec![
            rule(
                "registered.inheritance.step",
                Mode::Entailment,
                atom("next", &["scope", "parent"]),
                vec![
                    atom("frontier", &["scope", "node"]),
                    atom("extends", &["scope", "node", "parent"]),
                ],
            ),
            rule(
                REGISTERED_INHERITANCE_CYCLE_RULE_ID,
                Mode::Validation,
                atom("inheritance_cycle", &["scope", "root"]),
                vec![
                    atom("query_root", &["scope", "root"]),
                    atom("next", &["scope", "root"]),
                ],
            ),
        ],
    }
}

fn structural_rules() -> Vec<Rule> {
    vec![
        rule(
            "overlap.ancestor.direct",
            Mode::Entailment,
            atom("ancestor", &["scope", "child", "parent"]),
            vec![atom("extends", &["scope", "child", "parent"])],
        ),
        rule(
            "overlap.ancestor.transitive",
            Mode::Entailment,
            atom("ancestor", &["scope", "child", "root"]),
            vec![
                atom("ancestor", &["scope", "child", "parent"]),
                atom("extends", &["scope", "parent", "root"]),
            ],
        ),
        rule(
            "overlap.inheritance.cycle",
            Mode::Validation,
            atom("inheritance_cycle", &["scope", "type"]),
            vec![atom("ancestor", &["scope", "type", "type"])],
        ),
        rule(
            "overlap.members.disjoint",
            Mode::Validation,
            atom("member_collision", &["scope", "owner", "member"]),
            vec![
                atom(
                    "field",
                    &["scope", "owner", "member", "kind", "nullable", "computed"],
                ),
                atom(
                    "link",
                    &[
                        "scope", "owner", "member", "target", "to", "from", "required", "acyclic",
                    ],
                ),
            ],
        ),
    ]
}

fn cardinality_rules() -> Vec<Rule> {
    let mut rules = Vec::new();
    for (dimension, parent, child) in [
        (
            "to",
            [constant("one"), variable("p_from"), variable("p_required")],
            [constant("many"), variable("c_from"), variable("c_required")],
        ),
        (
            "from",
            [variable("p_to"), constant("one"), variable("p_required")],
            [variable("c_to"), constant("many"), variable("c_required")],
        ),
        (
            "required",
            [
                variable("p_to"),
                variable("p_from"),
                Term::Constant(Value::Bool(true)),
            ],
            [
                variable("c_to"),
                variable("c_from"),
                Term::Constant(Value::Bool(false)),
            ],
        ),
    ] {
        let mut head = atom("cardinality_widening", &["scope", "child", "member"]);
        head.terms.push(constant(dimension));
        rules.push(rule(
            &format!("overlap.cardinality.{dimension}"),
            Mode::Validation,
            head,
            vec![
                atom("extends", &["scope", "child", "parent"]),
                link("parent", "p_target", "p_acyclic", parent),
                link("child", "c_target", "c_acyclic", child),
            ],
        ));
    }
    rules
}

fn variable(name: &str) -> Term {
    Term::Variable(name.to_owned())
}

fn constant(text: &str) -> Term {
    Term::Constant(Value::Text(text.to_owned()))
}

fn atom(predicate: &str, variables: &[&str]) -> Atom {
    Atom {
        predicate: predicate.to_owned(),
        terms: variables.iter().map(|name| variable(name)).collect(),
    }
}

fn link(owner: &str, target: &str, acyclic: &str, cardinality: [Term; 3]) -> Atom {
    let mut link = atom("link", &["scope", owner, "member", target]);
    link.terms.extend(cardinality);
    link.terms.push(variable(acyclic));
    link
}

fn rule(id: &str, mode: Mode, head: Atom, premises: Vec<Atom>) -> Rule {
    Rule {
        id: id.to_owned(),
        mode,
        head,
        body: premises.into_iter().map(Literal::Positive).collect(),
    }
}
