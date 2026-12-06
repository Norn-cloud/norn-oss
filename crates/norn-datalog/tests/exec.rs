//! Executor checks against plain graph search and stratified negation identities.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    missing_docs,
    reason = "bounded executor fixtures fail fast"
)]

use std::collections::BTreeSet;

use norn_datalog::{
    Atom, Budget, Code, ExecBudget, Facts, Literal, Mode, Predicate, Program, RelationKind, Rule,
    Term, Tuple, Value, Version, evaluate,
};
#[cfg(not(target_arch = "wasm32"))]
use norn_testkit::hegel::{self, Hegel, Settings, TestCase, generators as gs};

fn variable(name: &str) -> Term {
    Term::Variable(name.to_owned())
}

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

fn atom(predicate: &str, terms: Vec<Term>) -> Atom {
    Atom {
        predicate: predicate.to_owned(),
        terms,
    }
}

fn over(predicate: &str, variables: &[&str]) -> Atom {
    atom(
        predicate,
        variables.iter().map(|name| variable(name)).collect(),
    )
}

fn positive(predicate: &str, variables: &[&str]) -> Literal {
    Literal::Positive(over(predicate, variables))
}

fn rule(id: &str, head: Atom, body: Vec<Literal>) -> Rule {
    Rule {
        id: id.to_owned(),
        mode: Mode::Entailment,
        head,
        body,
    }
}

fn predicate(name: &str, arity: usize, kind: RelationKind) -> Predicate {
    Predicate {
        name: name.to_owned(),
        arity,
        kind,
    }
}

/// `path` is the transitive closure of `edge`; `isolated` is every node with
/// no path from a `start` node, which needs `reached` complete first.
fn reachability() -> Program {
    Program {
        version: Version::V1,
        predicates: vec![
            predicate("edge", 2, RelationKind::Input),
            predicate("node", 1, RelationKind::Input),
            predicate("start", 1, RelationKind::Input),
            predicate("path", 2, RelationKind::Derived),
            predicate("reached", 1, RelationKind::Derived),
            predicate("isolated", 1, RelationKind::Derived),
        ],
        rules: vec![
            rule(
                "path.edge",
                over("path", &["a", "b"]),
                vec![positive("edge", &["a", "b"])],
            ),
            rule(
                "path.step",
                over("path", &["a", "c"]),
                vec![positive("path", &["a", "b"]), positive("edge", &["b", "c"])],
            ),
            rule(
                "reached.start",
                over("reached", &["a"]),
                vec![positive("start", &["a"])],
            ),
            rule(
                "reached.path",
                over("reached", &["b"]),
                vec![positive("start", &["a"]), positive("path", &["a", "b"])],
            ),
            rule(
                "isolated",
                over("isolated", &["a"]),
                vec![
                    Literal::Negative(over("reached", &["a"])),
                    positive("node", &["a"]),
                ],
            ),
        ],
    }
}

fn name(node: usize) -> String {
    format!("n{node:02}")
}

fn graph_facts(nodes: usize, edges: &[(usize, usize)], starts: &[usize]) -> Facts {
    Facts::from([
        ("edge".to_owned(), edge_tuples(edges.iter().copied())),
        (
            "node".to_owned(),
            (0..nodes).map(|node| vec![text(&name(node))]).collect(),
        ),
        (
            "start".to_owned(),
            starts.iter().map(|node| vec![text(&name(*node))]).collect(),
        ),
    ])
}

fn edge_tuples(edges: impl IntoIterator<Item = (usize, usize)>) -> Vec<Tuple> {
    edges
        .into_iter()
        .map(|(from, to)| vec![text(&name(from)), text(&name(to))])
        .collect()
}

/// Every `(from, to)` joined by a path of at least one edge, by search.
fn closure(nodes: usize, edges: &[(usize, usize)]) -> BTreeSet<(usize, usize)> {
    let mut paths = BTreeSet::new();
    for from in 0..nodes {
        let mut frontier = vec![from];
        while let Some(at) = frontier.pop() {
            for (_, to) in edges.iter().filter(|(source, _)| *source == at) {
                if paths.insert((from, *to)) {
                    frontier.push(*to);
                }
            }
        }
    }
    paths
}

fn run(program: &Program, facts: &Facts) -> norn_datalog::Evaluation {
    evaluate(program, facts, Budget::default(), ExecBudget::default()).expect("evaluates")
}

fn refused(program: &Program, facts: &Facts, budget: ExecBudget) -> norn_datalog::Diagnostic {
    evaluate(program, facts, Budget::default(), budget).expect_err("must be refused")
}

#[test]
fn constants_seeds_and_every_value_kind_take_part_in_joins() {
    let scope = Value::Scope(norn_ir::ScopeRef {
        org_id: Some("org".to_owned()),
        ..norn_ir::ScopeRef::default()
    });
    let program = Program {
        version: Version::V1,
        predicates: vec![
            predicate("item", 3, RelationKind::Input),
            predicate("flagged", 2, RelationKind::Derived),
            predicate("root", 1, RelationKind::Derived),
            predicate("rooted", 1, RelationKind::Derived),
        ],
        rules: vec![
            rule(
                "flagged",
                over("flagged", &["scope", "id"]),
                vec![Literal::Positive(atom(
                    "item",
                    vec![
                        variable("scope"),
                        variable("id"),
                        Term::Constant(Value::Bool(true)),
                    ],
                ))],
            ),
            rule(
                "root.seed",
                atom("root", vec![Term::Constant(text("b"))]),
                vec![],
            ),
            rule(
                "rooted",
                over("rooted", &["id"]),
                vec![
                    positive("root", &["id"]),
                    positive("flagged", &["scope", "id"]),
                ],
            ),
        ],
    };
    let facts = Facts::from([(
        "item".to_owned(),
        vec![
            vec![scope.clone(), text("a"), Value::Bool(true)],
            vec![scope.clone(), text("b"), Value::Bool(true)],
            vec![scope.clone(), text("c"), Value::Bool(false)],
            vec![scope.clone(), text("a"), Value::Bool(true)],
        ],
    )]);
    let result = run(&program, &facts);
    assert_eq!(
        result.tuples("flagged").to_vec(),
        vec![vec![scope.clone(), text("a")], vec![scope, text("b")]]
    );
    assert_eq!(result.tuples("root").to_vec(), vec![vec![text("b")]]);
    assert_eq!(result.tuples("rooted").to_vec(), vec![vec![text("b")]]);
    assert_eq!(result.usage.input_facts, 3);
    assert_eq!(result.usage.supplied_facts, 4);
}

#[test]
fn an_exhausted_budget_refuses_and_names_the_rule_that_was_running() {
    let chain: Vec<(usize, usize)> = (0..40).map(|node| (node, node + 1)).collect();
    let facts = graph_facts(41, &chain, &[0]);
    let program = reachability();
    let result = run(&program, &facts);
    assert_eq!(result.tuples("path").len(), 820);
    let needed = result.usage.work;
    let exact = ExecBudget {
        max_work: needed,
        ..ExecBudget::default()
    };
    assert!(evaluate(&program, &facts, Budget::default(), exact).is_ok());
    let work = refused(
        &program,
        &facts,
        ExecBudget {
            max_work: needed - 1,
            ..ExecBudget::default()
        },
    );
    assert_eq!(
        (work.code, work.rule_id.as_deref()),
        (Code::BudgetExhausted, Some("isolated"))
    );
    let mut limits = exact;
    limits.max_derived_facts = 60;
    let derived = refused(&program, &facts, limits);
    assert_eq!(derived.code, Code::BudgetExhausted);
    assert_eq!(derived.rule_id.as_deref(), Some("path.step"));

    let mut limits = exact;
    limits.max_input_facts = 81;
    assert_eq!(
        refused(&program, &facts, limits).code,
        Code::BudgetExhausted
    );
    limits.max_input_facts = ExecBudget::default().max_input_facts;
    limits.max_text_bytes = 100;
    assert_eq!(
        refused(&program, &facts, limits).code,
        Code::BudgetExhausted
    );
}

/// A large result and an overly wide rule both refuse before allocating.
#[test]
fn result_size_and_rule_width_are_bounded_before_anything_large_is_held() {
    let program = Program {
        version: Version::V1,
        predicates: vec![
            predicate("big", 1, RelationKind::Input),
            predicate("e", 1, RelationKind::Input),
            predicate("d", 3, RelationKind::Derived),
        ],
        rules: vec![rule(
            "d",
            over("d", &["x", "y", "z"]),
            vec![
                positive("big", &["x"]),
                positive("e", &["y"]),
                positive("e", &["z"]),
            ],
        )],
    };
    let facts = Facts::from([
        ("big".to_owned(), vec![vec![text(&"x".repeat(1 << 20))]]),
        (
            "e".to_owned(),
            (0..1_000).map(|n| vec![text(&format!("{n:04}"))]).collect(),
        ),
    ]);
    let refusal = refused(&program, &facts, ExecBudget::default());
    assert_eq!(
        (refusal.code, refusal.rule_id.as_deref()),
        (Code::BudgetExhausted, Some("d"))
    );
    let wide: Vec<String> = (1..=8_000).map(|n| format!("c{n}")).collect();
    let wide: Vec<&str> = wide.iter().map(String::as_str).collect();
    let program = Program {
        version: Version::V1,
        predicates: vec![
            predicate("e", 1, RelationKind::Input),
            predicate("w", 8_000, RelationKind::Input),
            predicate("h", 1, RelationKind::Derived),
        ],
        rules: vec![rule(
            "h",
            over("h", &["a"]),
            vec![
                positive("e", &["a"]),
                positive("e", &["b"]),
                positive("w", &wide),
            ],
        )],
    };
    let refusal = refused(&program, &Facts::new(), ExecBudget::default());
    assert_eq!(refusal.code, Code::BudgetExhausted);
}

/// In round three, `h(1, 9)` joins an old `a` with a new `b`, requiring the
/// executor to try new facts at the second premise.
#[test]
fn new_facts_are_tried_at_every_recursive_premise() {
    let unary = |name: &str| predicate(name, 1, RelationKind::Derived);
    let copy = |id, head, from| rule(id, over(head, &["x"]), vec![positive(from, &["x"])]);
    let mut predicates = ["s", "s2", "s3"]
        .map(|name| predicate(name, 1, RelationKind::Input))
        .to_vec();
    predicates.extend(["a", "b", "d1", "d2", "e1", "e2"].map(unary));
    predicates.push(predicate("h", 2, RelationKind::Derived));
    let program = Program {
        version: Version::V1,
        predicates,
        rules: vec![
            copy("a.s", "a", "s"),
            copy("d1", "d1", "s2"),
            copy("d2", "d2", "d1"),
            copy("a.d2", "a", "d2"),
            copy("e1", "e1", "s3"),
            copy("e2", "e2", "e1"),
            copy("b", "b", "e2"),
            rule(
                "h",
                over("h", &["x", "y"]),
                vec![positive("a", &["x"]), positive("b", &["y"])],
            ),
        ],
    };
    let facts = Facts::from([
        ("s".to_owned(), vec![vec![text("1")]]),
        ("s2".to_owned(), vec![vec![text("2")]]),
        ("s3".to_owned(), vec![vec![text("9")]]),
    ]);
    let result = run(&program, &facts);
    assert_eq!(
        result.tuples("h").to_vec(),
        vec![vec![text("1"), text("9")], vec![text("2"), text("9")]]
    );
}

#[test]
fn which_bad_fact_is_reported_does_not_depend_on_tuple_order() {
    let program = reachability();
    let bad = [vec![text("x")], vec![text("e\u{301}"), text("y")]];
    for order in [[0, 1], [1, 0]] {
        let facts = Facts::from([(
            "edge".to_owned(),
            order.iter().map(|index| bad[*index].clone()).collect(),
        )]);
        assert_eq!(
            refused(&program, &facts, ExecBudget::default()).code,
            Code::ArityMismatch
        );
    }
}

#[test]
fn facts_that_do_not_fit_the_declared_signatures_are_refused() {
    let program = reachability();
    let with = |relation: &str, tuple: Tuple| {
        let mut facts = graph_facts(2, &[(0, 1)], &[0]);
        facts.entry(relation.to_owned()).or_default().push(tuple);
        refused(&program, &facts, ExecBudget::default())
    };
    for (relation, tuple, code) in [
        ("missing", vec![text("x")], Code::UndefinedPredicate),
        ("path", vec![text("x"), text("y")], Code::DerivedInInput),
    ] {
        let diagnostic = with(relation, tuple);
        assert_eq!(
            (diagnostic.code, diagnostic.symbol.as_deref()),
            (code, Some(relation))
        );
    }
    assert_eq!(with("edge", vec![text("x")]).code, Code::ArityMismatch);
    assert_eq!(
        with("node", vec![text("e\u{301}")]).code,
        Code::NoncanonicalConstant
    );
}

#[test]
fn a_program_the_contract_refuses_is_never_run() {
    let mut program = reachability();
    program.rules.push(rule(
        "reached.loop",
        over("reached", &["a"]),
        vec![
            positive("node", &["a"]),
            Literal::Negative(over("isolated", &["a"])),
        ],
    ));
    let facts = graph_facts(2, &[(0, 1)], &[0]);
    let diagnostic = refused(&program, &facts, ExecBudget::default());
    assert_eq!(diagnostic.code, Code::RecursionThroughNegation);
    assert_eq!(
        Err(diagnostic),
        norn_datalog::validate(&program, Budget::default()).map(|_plan| ())
    );
}

#[cfg(not(target_arch = "wasm32"))]
fn graphs(tc: &TestCase) -> (norn_datalog::graph::Graph<usize>, Vec<usize>) {
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let node = || gs::integers::<usize>().max_value(count - 1);
    let edges = tc.draw(gs::vecs(hegel::tuples!(node(), node())).max_size(23));
    let graph = norn_datalog::graph::Graph {
        nodes: (0..count).collect(),
        edges,
    };
    (graph, tc.draw(gs::vecs(node()).max_size(2)))
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn recursion_and_negation_agree_with_graph_search() {
    use norn_datalog::Usage;

    Hegel::new(|tc| {
        let (graph, starts) = graphs(&tc);
        let nodes = graph.nodes.len();
        let program = reachability();
        let facts = graph_facts(nodes, &graph.edges, &starts);
        let baseline = run(&program, &facts);
        let expected = closure(nodes, &graph.edges);
        assert_eq!(
            baseline.tuples("path"),
            edge_tuples(expected.iter().copied())
        );
        let mut reached: BTreeSet<_> = starts.iter().copied().collect();
        reached.extend(
            expected
                .iter()
                .filter(|(from, _)| starts.contains(from))
                .map(|(_, to)| *to),
        );
        let isolated: Vec<_> = (0..nodes)
            .filter(|node| !reached.contains(node))
            .map(|node| vec![text(&name(node))])
            .collect();
        assert_eq!(baseline.tuples("isolated"), isolated);

        let width: usize = baseline
            .relations
            .iter()
            .flat_map(|relation| &relation.tuples)
            .map(Vec::len)
            .sum();
        assert_eq!(width, baseline.usage.derived_values);
        assert!(baseline.usage.peak_pending_values <= baseline.usage.derived_values);

        let rotate = tc.draw(gs::integers::<usize>().max_value(23));
        let mut shuffled = facts.clone();
        let mut repeated = facts.clone();
        for tuples in shuffled.values_mut().filter(|tuples| !tuples.is_empty()) {
            let at = rotate % tuples.len();
            tuples.rotate_left(at);
            tuples.reverse();
        }
        for tuples in repeated.values_mut() {
            tuples.extend_from_within(..);
        }
        let mut reversed = program.clone();
        reversed.rules.reverse();
        reversed.predicates.reverse();
        for (program, facts) in [
            (&program, &shuffled),
            (&program, &repeated),
            (&reversed, &facts),
        ] {
            let result = run(program, facts);
            assert_eq!(result.relations, baseline.relations);
            let supplied_facts = facts.values().map(Vec::len).sum();
            assert_eq!(
                result.usage,
                Usage {
                    supplied_facts,
                    ..baseline.usage
                }
            );
        }

        let mut program = program;
        program
            .predicates
            .retain(|p| matches!(p.name.as_str(), "edge" | "path"));
        program.rules.retain(|r| r.head.predicate == "path");
        let step = program
            .rules
            .iter_mut()
            .find(|rule| rule.id == "path.step")
            .unwrap();
        step.body[1] = positive("path", &["b", "c"]);
        let facts = Facts::from([("edge".to_owned(), edge_tuples(graph.edges.iter().copied()))]);
        let result = run(&program, &facts);
        assert_eq!(result.tuples("path"), edge_tuples(expected));
    })
    .settings(Settings::new().test_cases(256))
    .run();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn graph_reachability_refuses_exactly_past_the_walk_charge() {
    use norn_datalog::graph::{self, Budget, BudgetExceeded, Direction, Error, Limit};

    Hegel::new(|tc| {
        let (subject, seeds) = graphs(&tc);
        let upstream = tc.draw(gs::booleans());
        let direction = if upstream {
            Direction::Upstream
        } else {
            Direction::Downstream
        };
        let (nodes, edges) = (subject.nodes.len(), subject.edges.len());
        let budget = |max_steps| Budget {
            max_nodes: nodes,
            max_edges: edges,
            max_steps,
        };
        let walk = |steps| graph::reachability(&subject, &seeds, direction, budget(steps));
        let found = walk(usize::MAX).unwrap();
        let degrees = found.iter().map(|node| {
            subject
                .edges
                .iter()
                .filter(|(from, to)| if upstream { to == node } else { from == node })
                .count()
        });
        let charge = nodes + edges + seeds.len() + found.len() + degrees.sum::<usize>();
        assert_eq!(walk(charge), Ok(found));
        let below = charge - 1;
        assert_eq!(
            walk(below),
            Err(Error::BudgetExceeded(BudgetExceeded {
                resource: Limit::Steps,
                limit: below
            }))
        );
    })
    .settings(Settings::new().test_cases(256))
    .run();
}

#[test]
fn scc_partitions_a_chain_of_cycles_at_its_linear_budget() {
    use norn_datalog::graph::{Budget, BudgetExceeded, Error, Graph, Limit, strongly_connected};

    for count in [8, 1024] {
        let edges: Vec<_> = (0..count)
            .step_by(2)
            .flat_map(|node| [(node, node + 1), (node + 1, node), (node + 1, node + 2)])
            .collect();
        let graph = Graph {
            nodes: (0..=count).rev().collect(),
            edges,
        };
        let expected = (0..count)
            .step_by(2)
            .map(|node| BTreeSet::from([node, node + 1]))
            .chain([BTreeSet::from([count])])
            .collect::<Vec<_>>();
        let mut budget = Budget {
            max_nodes: graph.nodes.len(),
            max_edges: graph.edges.len(),
            max_steps: 8 * graph.nodes.len() + 2 * graph.edges.len(),
        };
        assert_eq!(strongly_connected(&graph, budget), Ok(expected));
        budget.max_steps -= 1;
        assert_eq!(
            strongly_connected(&graph, budget),
            Err(Error::BudgetExceeded(BudgetExceeded {
                resource: Limit::Steps,
                limit: budget.max_steps
            }))
        );
    }
}
