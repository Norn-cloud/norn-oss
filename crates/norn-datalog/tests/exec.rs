//! The executor against independent oracles: reachability computed by plain
//! graph search, and the set identities of stratified negation.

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
                vec![Literal::Positive(over("edge", &["a", "b"]))],
            ),
            rule(
                "path.step",
                over("path", &["a", "c"]),
                vec![
                    Literal::Positive(over("path", &["a", "b"])),
                    Literal::Positive(over("edge", &["b", "c"])),
                ],
            ),
            rule(
                "reached.start",
                over("reached", &["a"]),
                vec![Literal::Positive(over("start", &["a"]))],
            ),
            rule(
                "reached.path",
                over("reached", &["b"]),
                vec![
                    Literal::Positive(over("start", &["a"])),
                    Literal::Positive(over("path", &["a", "b"])),
                ],
            ),
            rule(
                "isolated",
                over("isolated", &["a"]),
                vec![
                    Literal::Negative(over("reached", &["a"])),
                    Literal::Positive(over("node", &["a"])),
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
fn a_cycle_closes_and_negation_reads_the_finished_relation() {
    // 0 -> 1 -> 2 -> 0 is a cycle; 3 -> 4 hangs off nothing; 5 is alone.
    let facts = graph_facts(6, &[(0, 1), (1, 2), (2, 0), (3, 4)], &[1]);
    let result = run(&reachability(), &facts);
    let path = |from: usize, to: usize| vec![text(&name(from)), text(&name(to))];
    assert_eq!(
        result.tuples("path").to_vec(),
        vec![
            path(0, 0),
            path(0, 1),
            path(0, 2),
            path(1, 0),
            path(1, 1),
            path(1, 2),
            path(2, 0),
            path(2, 1),
            path(2, 2),
            path(3, 4),
        ]
    );
    assert_eq!(
        result.tuples("isolated").to_vec(),
        vec![
            vec![text(&name(3))],
            vec![text(&name(4))],
            vec![text(&name(5))]
        ]
    );
    let names: Vec<&str> = result
        .relations
        .iter()
        .map(|relation| relation.predicate.as_str())
        .collect();
    assert_eq!(names, ["isolated", "path", "reached"]);
    assert_eq!(result.usage.derived_facts, 10 + 3 + 3);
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
            // Only rows whose flag is the constant `true`.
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
            // A ground clause with no body is a seed fact.
            rule(
                "root.seed",
                atom("root", vec![Term::Constant(text("b"))]),
                vec![],
            ),
            rule(
                "rooted",
                over("rooted", &["id"]),
                vec![
                    Literal::Positive(over("root", &["id"])),
                    Literal::Positive(over("flagged", &["scope", "id"])),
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
            // A repeated tuple is one fact.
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
fn the_overlap_pack_runs_as_data() {
    let scope = Value::Scope(norn_ir::ScopeRef::default());
    let link = |owner: &str, to: &str, required: bool| {
        vec![
            scope.clone(),
            text(owner),
            text("lines"),
            text("Line"),
            text(to),
            text("one"),
            Value::Bool(required),
            Value::Bool(false),
        ]
    };
    let facts = Facts::from([
        (
            "extends".to_owned(),
            vec![vec![scope.clone(), text("Child"), text("Parent")]],
        ),
        (
            "link".to_owned(),
            vec![link("Parent", "one", true), link("Child", "many", false)],
        ),
        (
            "field".to_owned(),
            vec![vec![
                scope.clone(),
                text("Child"),
                text("lines"),
                text("text"),
                Value::Bool(false),
                Value::Bool(false),
            ]],
        ),
    ]);
    let result = run(&norn_datalog::overlap::declared_metadata_v1(), &facts);
    let widened =
        |dimension: &str| vec![scope.clone(), text("Child"), text("lines"), text(dimension)];
    assert_eq!(
        result.tuples("cardinality_widening").to_vec(),
        vec![widened("required"), widened("to")]
    );
    assert_eq!(
        result.tuples("member_collision").to_vec(),
        vec![vec![scope.clone(), text("Child"), text("lines")]]
    );
    assert_eq!(result.tuples("inheritance_cycle").len(), 0);
}

#[test]
fn an_exhausted_budget_refuses_and_names_the_rule_that_was_running() {
    let chain: Vec<(usize, usize)> = (0..40).map(|node| (node, node + 1)).collect();
    let facts = graph_facts(41, &chain, &[0]);
    let program = reachability();
    // 41 nodes in a chain have 820 paths.
    assert_eq!(run(&program, &facts).tuples("path").len(), 820);
    // The meter is exact: the work a run reports is enough, one unit less is not.
    let needed = run(&program, &facts).usage.work;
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
    let derived = refused(
        &program,
        &facts,
        ExecBudget {
            // Round one derives 40 paths and 1 reached node; the 20th
            // two-edge path is the 61st fact.
            max_derived_facts: 60,
            ..ExecBudget::default()
        },
    );
    assert_eq!(
        (derived.code, derived.rule_id.as_deref()),
        (Code::BudgetExhausted, Some("path.step"))
    );
    let input = refused(
        &program,
        &facts,
        ExecBudget {
            max_input_facts: 81,
            ..ExecBudget::default()
        },
    );
    assert_eq!(input.code, Code::BudgetExhausted);
    let bytes = refused(
        &program,
        &facts,
        ExecBudget {
            max_text_bytes: 100,
            ..ExecBudget::default()
        },
    );
    assert_eq!(bytes.code, Code::BudgetExhausted);
}

/// The reviewers' size programs: a rule that would copy one large value into
/// a million facts, and a rule too wide to bind. Both refuse before any large
/// allocation.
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
                Literal::Positive(over("big", &["x"])),
                Literal::Positive(over("e", &["y"])),
                Literal::Positive(over("e", &["z"])),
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
    // `h(A) :- e(A), e(B), w(C1, ..., C8000)`: too wide to admit at all.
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
                Literal::Positive(over("e", &["a"])),
                Literal::Positive(over("e", &["b"])),
                Literal::Positive(over("w", &wide)),
            ],
        )],
    };
    let refusal = refused(&program, &Facts::new(), ExecBudget::default());
    assert_eq!(refusal.code, Code::BudgetExhausted);
}

/// Two premises from the stratum being evaluated grow in the same round:
/// `a` gains `2` and `b` gains `9` in round three, while `a` already holds
/// `1`. `h(1, 9)` joins an old `a` with a new `b`, so it is found only if the
/// new facts are tried at the second premise as well as the first. (Plain
/// transitive closure cannot show this: it always has a derivation that only
/// needs the first premise's new facts.)
#[test]
fn new_facts_are_tried_at_every_recursive_premise() {
    let unary = |name: &str| predicate(name, 1, RelationKind::Derived);
    let copy = |id: &str, head: &str, from: &str| {
        rule(
            id,
            over(head, &["x"]),
            vec![Literal::Positive(over(from, &["x"]))],
        )
    };
    let program = Program {
        version: Version::V1,
        predicates: vec![
            predicate("s", 1, RelationKind::Input),
            predicate("s2", 1, RelationKind::Input),
            predicate("s3", 1, RelationKind::Input),
            unary("a"),
            unary("b"),
            unary("d1"),
            unary("d2"),
            unary("e1"),
            unary("e2"),
            predicate("h", 2, RelationKind::Derived),
        ],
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
                vec![
                    Literal::Positive(over("a", &["x"])),
                    Literal::Positive(over("b", &["y"])),
                ],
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
    let undefined = with("missing", vec![text("x")]);
    assert_eq!(
        (undefined.code, undefined.symbol.as_deref()),
        (Code::UndefinedPredicate, Some("missing"))
    );
    let derived = with("path", vec![text("x"), text("y")]);
    assert_eq!(
        (derived.code, derived.symbol.as_deref()),
        (Code::DerivedInInput, Some("path"))
    );
    assert_eq!(with("edge", vec![text("x")]).code, Code::ArityMismatch);
    // U+0065 U+0301 is not NFC; its composed form is U+00E9.
    assert_eq!(
        with("node", vec![text("e\u{301}")]).code,
        Code::NoncanonicalConstant
    );
}

#[test]
fn a_program_the_contract_refuses_is_never_run() {
    let mut program = reachability();
    // `reached` now depends negatively on `isolated`, which depends on it.
    program.rules.push(rule(
        "reached.loop",
        over("reached", &["a"]),
        vec![
            Literal::Positive(over("node", &["a"])),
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

        // Every pending value was charged before it was held.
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
            // Only the raw supplied count sees the repeats.
            let supplied_facts = facts.values().map(Vec::len).sum();
            assert_eq!(
                result.usage,
                Usage {
                    supplied_facts,
                    ..baseline.usage
                }
            );
        }

        // A join with two recursive premises must try the delta at both premises.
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
        step.body[1] = Literal::Positive(over("path", &["b", "c"]));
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
fn a_ten_thousand_node_chain_stays_linear_in_engine_work() {
    use norn_datalog::graph::{Budget, Direction, Graph, reachability_with_work};
    let nodes = 10_000_usize;
    let chain = Graph {
        nodes: (0..nodes).collect::<Vec<_>>(),
        edges: (0..nodes - 1).map(|node| (node, node + 1)).collect(),
    };
    let charge = nodes + (nodes - 1) + 1 + nodes + (nodes - 1);
    let budget = |max_steps| Budget {
        max_nodes: nodes,
        max_edges: nodes - 1,
        max_steps,
    };
    let (found, work) =
        reachability_with_work(&chain, &[0], Direction::Downstream, budget(charge)).unwrap();
    assert_eq!(found.len(), nodes);
    assert!(work <= 32 * (2 * nodes), "{work}");
    assert!(
        reachability_with_work(&chain, &[0], Direction::Downstream, budget(charge - 1)).is_err()
    );
}
