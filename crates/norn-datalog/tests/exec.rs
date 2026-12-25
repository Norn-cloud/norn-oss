#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    missing_docs,
    reason = "bounded executor fixtures fail fast"
)]

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::{
    Atom, Budget, Code, ExecBudget, Facts, Literal, Mode, Predicate, Program, RelationKind, Rule,
    Term, Tuple, Value, Version, evaluate, surface,
};
#[cfg(not(target_arch = "wasm32"))]
use norn_testkit::hegel::{self, Hegel, Settings, TestCase, generators as gs};

fn over(p: &str, vars: &[&str]) -> Atom {
    let terms = vars
        .iter()
        .map(|v| Term::Variable((*v).to_owned()))
        .collect();
    Atom {
        predicate: p.to_owned(),
        terms,
    }
}

fn rule(id: &str, head: Atom, body: Vec<Literal>) -> Rule {
    Rule {
        id: id.to_owned(),
        mode: Mode::Entailment,
        head,
        body,
    }
}

#[test]
fn interleaved_deltas_preserve_secondary_lookups_and_exact_work() {
    let mut path = over("path", &["v"]);
    path.terms.push(Term::Constant(Value::Bool(true)));
    let mut next = path.clone();
    next.terms[0] = Term::Variable("u".into());
    let program = Program {
        version: Version::V1,
        predicates: ["edge", "seed", "path"]
            .map(|p| Predicate {
                name: p.into(),
                arity: 2,
                kind: if p == "path" {
                    RelationKind::Derived
                } else {
                    RelationKind::Input
                },
            })
            .to_vec(),
        rules: vec![
            rule(
                "init",
                over("path", &["x", "y"]),
                vec![Literal::Positive(over("seed", &["x", "y"]))],
            ),
            rule(
                "step",
                next,
                vec![
                    Literal::Positive(path),
                    Literal::Positive(over("edge", &["u", "v"])),
                ],
            ),
        ],
    };
    let row = |i| vec![Value::Text(name(i)), Value::Bool(true)];
    let facts = Facts::from([
        ("seed".to_owned(), vec![row(2)]),
        ("edge".to_owned(), edge_tuples([(0, 2), (1, 0), (2, 1)])),
    ]);
    let run = |max_work| {
        evaluate(
            &program,
            &facts,
            Budget::default(),
            ExecBudget {
                max_work,
                ..ExecBudget::default()
            },
        )
    };
    let result = run(94).unwrap();
    assert_eq!(result.tuples("path"), &[row(0), row(1), row(2)]);
    assert_eq!(result.usage.rounds, 4);
    assert_eq!(result.usage.work, 94);
    assert_eq!(result, run(95).unwrap());
    let error = run(93).unwrap_err();
    assert_eq!(error.code, Code::BudgetExhausted);
    assert_eq!(error.rule_id.as_deref(), Some("step"));
}

fn reachability() -> Program {
    let pos = |p, v| Literal::Positive(over(p, v));
    let neg = |p, v| Literal::Negative(over(p, v));
    let predicates = [
        ("edge", 2, RelationKind::Input),
        ("node", 1, RelationKind::Input),
        ("start", 1, RelationKind::Input),
        ("path", 2, RelationKind::Derived),
        ("reached", 1, RelationKind::Derived),
        ("isolated", 1, RelationKind::Derived),
    ]
    .map(|(n, arity, kind)| Predicate {
        name: n.to_owned(),
        arity,
        kind,
    })
    .to_vec();
    let (pe, ps) = (over("path", &["a", "b"]), over("path", &["a", "c"]));
    let (rs, rp, is) = (
        over("reached", &["a"]),
        over("reached", &["b"]),
        over("isolated", &["a"]),
    );
    let step = vec![pos("path", &["a", "b"]), pos("edge", &["b", "c"])];
    let rpath = vec![pos("start", &["a"]), pos("path", &["a", "b"])];
    let ibody = vec![neg("reached", &["a"]), pos("node", &["a"])];
    let rules = vec![
        rule("path.edge", pe, vec![pos("edge", &["a", "b"])]),
        rule("path.step", ps, step),
        rule("reached.start", rs, vec![pos("start", &["a"])]),
        rule("reached.path", rp, rpath),
        rule("isolated", is, ibody),
    ];
    Program {
        version: Version::V1,
        predicates,
        rules,
    }
}

#[test]
fn marking_masks_match_sparse_closure_and_budget_boundaries() {
    use norn_datalog::dataflow::propagate;
    let names: Vec<_> = (0..64).map(name).collect();
    let seeds: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, label)| (if i % 2 == 0 { "a" } else { "b" }, label.as_str()))
        .chain([("a", "n00")])
        .collect();
    let edges = [
        ("a", "c"),
        ("b", "c"),
        ("a", "c"),
        ("c", "a"),
        ("c", "d"),
        ("d", "d"),
    ];
    let sparse = |mut budget: ExecBudget| -> Result<_, norn_datalog::Diagnostic> {
        budget.max_work += 3;
        budget.max_derived_facts += 1;
        budget.max_derived_values += 2;
        budget.max_result_bytes += 6;
        let mut result = propagate(seeds.iter().copied().chain([("x", "z")]), edges, budget)?;
        assert_eq!(result.remove("x"), Some(BTreeSet::from(["z".to_owned()])));
        Ok(result)
    };
    let exact = ExecBudget {
        max_derived_facts: 224,
        max_derived_values: 448,
        max_result_bytes: 1792,
        max_work: 2 * (65 + 6) + 64 * 2 + 32 * 2 + 64 * 3 + 64 * 2,
        ..ExecBudget::default()
    };
    for budget in [
        exact,
        ExecBudget {
            max_work: exact.max_work - 1,
            ..exact
        },
        ExecBudget {
            max_derived_facts: 223,
            ..exact
        },
        ExecBudget {
            max_derived_values: 447,
            ..exact
        },
        ExecBudget {
            max_result_bytes: 1791,
            ..exact
        },
    ] {
        let masked = propagate(seeds.iter().copied(), edges, budget);
        assert_eq!(masked, sparse(budget));
        assert_eq!(masked.is_ok(), budget == exact);
    }
}

fn name(n: usize) -> String {
    format!("n{n:02}")
}

fn edge_tuples(edges: impl IntoIterator<Item = (usize, usize)>) -> Vec<Tuple> {
    edges
        .into_iter()
        .map(|(a, b)| vec![Value::Text(name(a)), Value::Text(name(b))])
        .collect()
}

fn closure(nodes: usize, edges: &[(usize, usize)]) -> BTreeSet<(usize, usize)> {
    let mut paths = BTreeSet::new();
    for from in 0..nodes {
        let mut q = vec![from];
        while let Some(at) = q.pop() {
            for &(_, to) in edges.iter().filter(|(s, _)| *s == at) {
                if paths.insert((from, to)) {
                    q.push(to);
                }
            }
        }
    }
    paths
}

#[cfg(not(target_arch = "wasm32"))]
fn graphs(tc: &TestCase) -> (norn_datalog::graph::Graph<usize>, Vec<usize>) {
    let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let node = || gs::integers::<usize>().max_value(n - 1);
    let edges = tc.draw(gs::vecs(hegel::tuples!(node(), node())).max_size(23));
    let g = norn_datalog::graph::Graph {
        nodes: (0..n).collect(),
        edges,
    };
    (g, tc.draw(gs::vecs(node()).max_size(2)))
}

#[cfg(not(target_arch = "wasm32"))]
fn check_surface(
    prep: &surface::PreparedProgram,
    nodes: usize,
    edges: &[(usize, usize)],
    starts: &[usize],
    expected: &BTreeSet<(usize, usize)>,
    iso: &[usize],
) {
    let (mut st, mut b) = (
        surface::InMemoryStorage::new(),
        surface::NumberedFactsBuilder::new(),
    );
    let (sv, iv) = (|s: &str| surface::Value::string(s), surface::Value::integer);
    let mut put = |rel: &str, row: &[surface::Value]| {
        st.insert_row(rel, row);
        b.push_values(rel, row).unwrap();
    };
    let mut weights = BTreeMap::new();
    for n in 0..nodes {
        let (s, w) = (name(n), i64::try_from((n % 5) + 1).unwrap());
        put("node", &[sv(&s)]);
        put("weight", &[sv(&s), iv(w)]);
        weights.insert(s, w);
    }
    for &s in starts {
        put("start", &[sv(&name(s))]);
    }
    let mut deg: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for &(x, y) in edges {
        let (sx, sy) = (name(x), name(y));
        put("edge", &[sv(&sx), sv(&sy)]);
        deg.entry(sx).or_default().insert(sy);
    }
    let sb = surface::Budget::default();
    let d1 = prep.evaluate(&st, None, sb).unwrap();
    let d2 = prep.evaluate_numbered(&b.finish(), None, sb).unwrap();
    let pair = |&(x, y): &(usize, usize)| vec![sv(&name(x)), sv(&name(y))];
    let wp: Vec<_> = expected.iter().map(pair).collect();
    let wpr: Vec<_> = expected.iter().filter(|(x, y)| x != y).map(pair).collect();
    let wi: Vec<_> = iso.iter().map(|&n| vec![sv(&name(n))]).collect();
    let wd: Vec<_> = deg
        .into_iter()
        .map(|(k, v)| vec![sv(&k), iv(i64::try_from(v.len()).unwrap())])
        .collect();
    let wb: Vec<_> = weights
        .iter()
        .map(|(k, &w)| vec![sv(k), iv(w + 1)])
        .collect();
    assert_eq!(d1.tuples("path"), wp.as_slice());
    assert_eq!(d2.tuples("path"), wp.as_slice());
    assert_eq!(d1.tuples("proper"), wpr.as_slice());
    assert_eq!(d1.tuples("isolated"), wi.as_slice());
    assert_eq!(d1.tuples("out_deg"), wd.as_slice());
    assert_eq!(d1.tuples("bumped"), wb.as_slice());
    let tiny = surface::Budget::new(usize::MAX, usize::MAX, 100, 0);
    assert!(prep.evaluate(&st, Some(&["isolated"]), tiny).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn recursion_and_negation_agree_with_graph_search() {
    const SRC: &str = "path(A, B) :- edge(A, B). path(A, C) :- path(A, B), edge(B, C).\n\
        proper(A, B) :- path(A, B), A != B. reached(A) :- start(A).\n\
        reached(B) :- start(A), path(A, B). isolated(A) :- node(A), !reached(A).\n\
        has_exit(A) :- edge(A, _). out_deg(A, count(B)) :- edge(A, B).\n\
        bumped(A, Y) :- weight(A, W), W >= 1, Y = (W + 1), Y > 1.";
    let prep = surface::Environment::new().parse_and_compile(SRC).unwrap();
    let bad1 = surface::parse_program("p(X) :- n(X), !q(X). q(X) :- n(X), !p(X).").unwrap();
    let bad2 = surface::parse_program("p(X, Y) :- n(X).").unwrap();
    assert!(matches!(
        bad1.strata(),
        Err(surface::Error::NotStratifiable { .. })
    ));
    assert!(matches!(
        bad2.strata(),
        Err(surface::Error::UnsafeRule { .. })
    ));
    let eval = |p: &Program, f: &Facts, b: ExecBudget| evaluate(p, f, Budget::default(), b);

    Hegel::new(|tc| {
        let (graph, starts) = graphs(&tc);
        let nodes = graph.nodes.len();
        let program = reachability();
        let tv = |n: usize| vec![Value::Text(name(n))];
        let facts = Facts::from([
            ("edge".to_owned(), edge_tuples(graph.edges.iter().copied())),
            ("node".to_owned(), (0..nodes).map(tv).collect()),
            ("start".to_owned(), starts.iter().copied().map(tv).collect()),
        ]);
        let def = ExecBudget::default();
        let base = eval(&program, &facts, def).unwrap();
        let dec = serde_json::from_slice(&serde_json::to_vec(&program).unwrap()).unwrap();
        let exact = ExecBudget {
            max_work: base.usage.work,
            ..def
        };
        assert_eq!(eval(&dec, &facts, exact).unwrap().relations, base.relations);
        if let Some(max_work) = base.usage.work.checked_sub(1) {
            let lim = ExecBudget { max_work, ..def };
            assert_eq!(
                eval(&program, &facts, lim).unwrap_err().code,
                Code::BudgetExhausted
            );
        }
        let expected = closure(nodes, &graph.edges);
        assert_eq!(base.tuples("path"), edge_tuples(expected.iter().copied()));
        let mut reached: BTreeSet<_> = starts.iter().copied().collect();
        for &(f, t) in &expected {
            if starts.contains(&f) {
                reached.insert(t);
            }
        }
        let iso: Vec<_> = (0..nodes).filter(|n| !reached.contains(n)).collect();
        let iso_rows: Vec<_> = iso.iter().copied().map(tv).collect();
        assert_eq!(base.tuples("isolated"), iso_rows);
        check_surface(&prep, nodes, &graph.edges, &starts, &expected, &iso);
        let width: usize = base
            .relations
            .iter()
            .flat_map(|r| &r.tuples)
            .map(Vec::len)
            .sum();
        assert_eq!(width, base.usage.derived_values);
        assert!(base.usage.peak_pending_values <= base.usage.derived_values);

        let rot = tc.draw(gs::integers::<usize>().max_value(23));
        check_invariants(&program, &facts, &base, rot, &graph.edges, &expected);
    })
    .settings(Settings::new().test_cases(128))
    .run();
}

#[cfg(not(target_arch = "wasm32"))]
fn check_invariants(
    program: &Program,
    facts: &Facts,
    base: &norn_datalog::Evaluation,
    rot: usize,
    edges: &[(usize, usize)],
    expected: &BTreeSet<(usize, usize)>,
) {
    use norn_datalog::Usage;
    let eval = |p: &Program, f: &Facts| evaluate(p, f, Budget::default(), ExecBudget::default());
    let (mut shuf, mut rep, mut rev) = (facts.clone(), facts.clone(), program.clone());
    for t in shuf.values_mut().filter(|t| !t.is_empty()) {
        let at = rot % t.len();
        t.rotate_left(at);
        t.reverse();
    }
    for t in rep.values_mut() {
        t.extend_from_within(..);
    }
    rev.rules.reverse();
    rev.predicates.reverse();
    for (p, f) in [(program, &shuf), (program, &rep), (&rev, facts)] {
        let r = eval(p, f).unwrap();
        let supplied_facts = f.values().map(Vec::len).sum();
        assert_eq!(r.relations, base.relations);
        assert_eq!(
            r.usage,
            Usage {
                supplied_facts,
                ..base.usage
            }
        );
    }
    let mut looped = program.clone();
    let neg = vec![
        Literal::Positive(over("node", &["a"])),
        Literal::Negative(over("isolated", &["a"])),
    ];
    looped
        .rules
        .push(rule("reached.loop", over("reached", &["a"]), neg));
    let d = eval(&looped, facts).unwrap_err();
    assert_eq!(d.code, Code::RecursionThroughNegation);
    assert_eq!(
        Err(d),
        norn_datalog::validate(&looped, Budget::default()).map(|_| ())
    );
    let mut p = program.clone();
    p.predicates
        .retain(|pr| matches!(pr.name.as_str(), "edge" | "path"));
    p.rules.retain(|r| r.head.predicate == "path");
    p.rules
        .iter_mut()
        .find(|r| r.id == "path.step")
        .unwrap()
        .body[1] = Literal::Positive(over("path", &["b", "c"]));
    let f = Facts::from([("edge".to_owned(), edge_tuples(edges.iter().copied()))]);
    assert_eq!(
        eval(&p, &f).unwrap().tuples("path"),
        edge_tuples(expected.iter().copied())
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn graph_reachability_refuses_exactly_past_the_walk_charge() {
    use norn_datalog::graph::{self, Budget, BudgetExceeded, Direction, Error, Limit};
    Hegel::new(|tc| {
        let (subject, seeds) = graphs(&tc);
        let up = tc.draw(gs::booleans());
        let dir = if up {
            Direction::Upstream
        } else {
            Direction::Downstream
        };
        let (max_nodes, max_edges) = (subject.nodes.len(), subject.edges.len());
        let walk = |max_steps| {
            let b = Budget {
                max_nodes,
                max_edges,
                max_steps,
            };
            graph::reachability(&subject, &seeds, dir, b)
        };
        let found = walk(usize::MAX).unwrap();
        let edge_match = |n: &usize| {
            subject
                .edges
                .iter()
                .filter(|(f, t)| if up { t == n } else { f == n })
                .count()
        };
        let deg: usize = found.iter().map(edge_match).sum();
        let charge = max_nodes + max_edges + seeds.len() + found.len() + deg;
        let lim = BudgetExceeded {
            resource: Limit::Steps,
            limit: charge - 1,
        };
        assert_eq!(
            (walk(charge), walk(charge - 1)),
            (Ok(found), Err(Error::BudgetExceeded(lim)))
        );
    })
    .settings(Settings::new().test_cases(256))
    .run();
}
