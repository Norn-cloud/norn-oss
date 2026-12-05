//! The consistency engine must bite: each diagnostic fires on a planted
//! contradiction and stays silent on clean theories (norn#63 ).

use crate::checker_fixture::codes_of;
use crate::ir_fixture as ir;
use norn_checker::consistency::{
    Atom, ChaseBudget, ChaseError, ChaseOutcome, Dependency, Egd, Fact, RuleOrigin, Term, Tgd,
    Theory, Value, chase, check_non_vacuity, codes, non_vacuity_witness,
};
use serde_json::json;

fn var(name: &str) -> Term {
    Term::Var(name.to_owned())
}

fn konst(text: &str) -> Term {
    Term::Const(text.to_owned())
}

fn atom(relation: &str, terms: &[Term]) -> Atom {
    Atom {
        relation: relation.to_owned(),
        terms: terms.to_vec(),
    }
}

fn origin(id: &str) -> RuleOrigin {
    RuleOrigin {
        artifact_id: Some(format!("artifact.{id}")),
        pointer: format!("/rules/{id}"),
    }
}

fn tgd(id: &str, body: &[Atom], head: &[Atom]) -> Dependency {
    Dependency::Tgd(Tgd {
        id: id.to_owned(),
        origin: origin(id),
        body: body.to_vec(),
        head: head.to_vec(),
    })
}

fn egd(id: &str, body: &[Atom], left: Term, right: Term) -> Dependency {
    Dependency::Egd(Egd {
        id: id.to_owned(),
        origin: origin(id),
        body: body.to_vec(),
        left,
        right,
    })
}

fn fact(relation: &str, values: &[&str]) -> Fact {
    Fact {
        relation: relation.to_owned(),
        values: values
            .iter()
            .map(|v| Value::Const((*v).to_owned()))
            .collect(),
    }
}

fn theory(dependencies: Vec<Dependency>) -> Theory {
    Theory { dependencies }
}

/// System A allows many customers per invoice; the canon says exactly one.
fn invoice_mapping() -> Theory {
    theory(vec![
        tgd(
            "map.a_invoice",
            &[atom("AInvoice", &[var("i"), var("c")])],
            &[atom("Invoice", &[var("i"), var("c")])],
        ),
        egd(
            "canon.invoice_one_customer",
            &[
                atom("Invoice", &[var("i"), var("c1")]),
                atom("Invoice", &[var("i"), var("c2")]),
            ],
            var("c1"),
            var("c2"),
        ),
        tgd(
            "canon.line_has_invoice",
            &[atom("Line", &[var("l")])],
            &[atom("LineOf", &[var("l"), var("i")])],
        ),
    ])
}

/// A derived state contradicts an authored default: every posted invoice has
/// status `posted`, every invoice has status `draft`, and every invoice is
/// posted.
fn contradictory_lifecycle() -> Theory {
    theory(vec![
        tgd(
            "derived.invoice_posted",
            &[atom("Invoice", &[var("i"), var("s")])],
            &[atom("Posted", &[var("i")])],
        ),
        egd(
            "lifecycle.posted_status",
            &[
                atom("Posted", &[var("i")]),
                atom("Invoice", &[var("i"), var("s")]),
            ],
            var("s"),
            konst("posted"),
        ),
        egd(
            "lifecycle.initial_draft",
            &[atom("Invoice", &[var("i"), var("s")])],
            var("s"),
            konst("draft"),
        ),
        tgd(
            "unrelated",
            &[atom("Line", &[var("l")])],
            &[atom("LineOf", &[var("l"), var("i")])],
        ),
    ])
}

#[test]
fn existential_cycles_are_refused() {
    let theory = theory(vec![
        tgd(
            "person_has_parent",
            &[atom("Person", &[var("x")])],
            &[atom("Parent", &[var("x"), var("y")])],
        ),
        tgd(
            "parent_is_person",
            &[atom("Parent", &[var("x"), var("y")])],
            &[atom("Person", &[var("y")])],
        ),
    ]);
    assert_eq!(
        chase(&theory, &[], ChaseBudget::default()),
        Err(ChaseError::NotWeaklyAcyclic {
            rules: vec!["person_has_parent".to_owned()]
        })
    );
    let findings = check_non_vacuity(&theory, ChaseBudget::default());
    assert_eq!(codes_of(&findings), [codes::NOT_WEAKLY_ACYCLIC]);
    assert_eq!(
        findings[0].span.as_ref().unwrap().pointer,
        "/rules/person_has_parent"
    );
}

#[test]
fn exhausted_budgets_are_refusals_not_passes() {
    let budget = ChaseBudget {
        max_steps: 3,
        ..ChaseBudget::default()
    };
    let facts = [
        fact("AInvoice", &["inv1", "acme"]),
        fact("AInvoice", &["inv2", "acme"]),
    ];
    assert!(matches!(
        chase(&invoice_mapping(), &facts, budget),
        Err(ChaseError::BudgetExceeded {
            resource: "steps",
            ..
        })
    ));
    let findings = check_non_vacuity(&invoice_mapping(), budget);
    assert_eq!(codes_of(&findings), [codes::CHASE_REFUSED]);
    let budget = ChaseBudget {
        max_facts: 1,
        ..ChaseBudget::default()
    };
    assert!(matches!(
        chase(&invoice_mapping(), &facts, budget),
        Err(ChaseError::BudgetExceeded {
            resource: "facts",
            ..
        })
    ));
}

#[test]
fn a_later_refusal_keeps_earlier_contradictions() {
    let mut theory = contradictory_lifecycle();
    theory.dependencies.push(tgd(
        "zeta.0",
        &[atom("Zeta", &[var("x")])],
        &[atom("Zeta1", &[var("x"), var("y")])],
    ));
    for k in 1..40 {
        theory.dependencies.push(tgd(
            &format!("zeta.{k}"),
            &[atom(&format!("Zeta{k}"), &[var("x"), var("y")])],
            &[atom(&format!("Zeta{}", k + 1), &[var("y"), var("z")])],
        ));
    }
    let budget = ChaseBudget {
        max_steps: 2000,
        ..ChaseBudget::default()
    };
    assert!(matches!(
        non_vacuity_witness(&theory, "Invoice", budget),
        Ok(ChaseOutcome::Conflict(_))
    ));
    assert!(matches!(
        non_vacuity_witness(&theory, "Zeta", budget),
        Err(ChaseError::BudgetExceeded { .. })
    ));
    let findings = check_non_vacuity(&theory, budget);
    assert_eq!(codes_of(&findings), [codes::VACUOUS, codes::CHASE_REFUSED]);
}

/// `e1` is redundant, but the chase without it enumerates
/// `e2`'s matches far past a small budget.
fn redundant_equation() -> Theory {
    theory(vec![
        tgd(
            "t",
            &[atom("A", &[var("x")])],
            &[
                atom("R", &[var("y1")]),
                atom("R", &[var("y2")]),
                atom("R", &[var("y3")]),
            ],
        ),
        egd("e1", &[atom("R", &[var("x")])], var("x"), konst("a")),
        egd(
            "e2",
            &[
                atom("R", &[var("u")]),
                atom("R", &[var("v")]),
                atom("R", &[var("w")]),
                atom("R", &[var("p")]),
                atom("R", &[var("q")]),
            ],
            konst("a"),
            konst("b"),
        ),
    ])
}

#[test]
fn minimisation_never_claims_minimality_on_a_refused_subset() {
    let facts = [fact("A", &["seed"])];
    let small = ChaseBudget {
        max_steps: 100,
        ..ChaseBudget::default()
    };
    assert!(matches!(
        chase(&redundant_equation(), &facts, small),
        Err(ChaseError::BudgetExceeded {
            resource: "steps",
            ..
        })
    ));
    let ChaseOutcome::Conflict(conflict) =
        chase(&redundant_equation(), &facts, ChaseBudget::default()).unwrap()
    else {
        panic!("expected a conflict");
    };
    assert_eq!(conflict.rules, ["t", "e2"]);
}

#[test]
fn a_generated_null_never_reuses_an_input_label() {
    let theory = theory(vec![
        tgd(
            "t_has_q",
            &[atom("T", &[var("x")])],
            &[atom("Q", &[var("x"), var("y")])],
        ),
        egd(
            "q_matches_a",
            &[
                atom("Q", &[var("x"), var("y")]),
                atom("A", &[var("y"), var("z")]),
            ],
            var("x"),
            var("z"),
        ),
    ]);
    let facts = [
        Fact {
            relation: "A".to_owned(),
            values: vec![Value::Null(usize::MAX), Value::Const("a".to_owned())],
        },
        fact("T", &["b"]),
    ];
    assert!(matches!(
        chase(&theory, &facts, ChaseBudget::default()),
        Err(ChaseError::BudgetExceeded {
            resource: "null labels",
            ..
        })
    ));
}

fn path_concept(
    equations: &serde_json::Value,
    many: bool,
) -> Result<norn_ir::ArtifactEnvelope, serde_json::Error> {
    serde_json::from_value(ir::Envelope::draft("paths.Node.entity", "entity", "paths", "Node", "0.1.0").scoped(ir::demo_scope()).authored(Some("paths.ts")).payload(json!({"entityVersion":"2.0", "objectType":{"name":"paths.Node",
            "links":[{"id":"next","target":"paths.Node","cardinality":{"to":if many {"many"} else {"one"},"from":"many"}}]},
            "extensions":{"norn.path-equations/1.0.0":equations}})))
}

#[test]
fn path_equation_base_only_errors_do_not_reject_tenant() {
    let base = [path_concept(
        &serde_json::json!([{"id":"bad","left":["missing"],"right":[]}]),
        false,
    )
    .unwrap()];
    let findings = norn_checker::check_entity_artifacts(
        &[],
        &norn_checker::EntityArtifactSetContext {
            registry: &std::collections::BTreeSet::new(),
            base: &base,
            tenant: None,
        },
    );
    assert_eq!(findings, [], "{findings:?}");
}

#[test]
fn path_equation_inherited_failure_names_tenant_subtype() {
    let base = [path_concept(
        &serde_json::json!([{"id":"identity","left":["next"],"right":[]}]),
        true,
    )
    .unwrap()];
    let mut child =
        serde_json::to_value(path_concept(&serde_json::json!([]), true).unwrap()).unwrap();
    child["payload"]["objectType"]["links"] = serde_json::json!([]);
    child["artifactId"] = serde_json::json!("paths.Child.entity");
    child["name"] = serde_json::json!("Child");
    child["payload"]["objectType"]["name"] = serde_json::json!("paths.Child");
    child["payload"]["objectType"]["extends"] = serde_json::json!("paths.Node");
    child["dependencies"] =
        serde_json::json!([ir::dependency("paths.Node.entity", "entity", "0.1.0")]);
    let findings = norn_checker::check_entity_artifacts(
        &[serde_json::from_value(child).unwrap()],
        &norn_checker::EntityArtifactSetContext {
            registry: &std::collections::BTreeSet::new(),
            base: &base,
            tenant: None,
        },
    );
    assert!(
        findings.iter().any(
            |finding| finding.code == "consistency.path_equation.invalid"
                && finding.artifact_id.as_deref() == Some("paths.Child.entity")
        ),
        "{findings:?}"
    );
    assert!(
        !findings
            .iter()
            .any(|finding| finding.artifact_id.as_deref() == Some("paths.Node.entity")),
        "{findings:?}"
    );
}
