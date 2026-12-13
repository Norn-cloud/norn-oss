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
        let wire = serde_json::to_vec(&program).expect("serialize");
        let decoded = serde_json::from_slice(&wire).expect("decode");
        let exact = ExecBudget {
            max_work: baseline.usage.work,
            ..ExecBudget::default()
        };
        let result = evaluate(&decoded, &facts, Budget::default(), exact).expect("exact budget");
        assert_eq!(result.relations, baseline.relations);
        if let Some(max_work) = baseline.usage.work.checked_sub(1) {
            assert_eq!(
                refused(
                    &program,
                    &facts,
                    ExecBudget {
                        max_work,
                        ..ExecBudget::default()
                    }
                )
                .code,
                Code::BudgetExhausted
            );
        }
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
