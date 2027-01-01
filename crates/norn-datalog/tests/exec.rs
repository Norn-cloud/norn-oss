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
#[test]
fn recursion_and_negation_agree_with_graph_search() {
    let mut unsafe_program = reachability();
    unsafe_program.rules.push(rule(
        "path.unsafe",
        over("path", &["a", "b"]),
        vec![Literal::Positive(over("node", &["a"]))],
    ));
    assert_eq!(
        norn_datalog::validate(&unsafe_program, Budget::default())
            .unwrap_err()
            .code,
        Code::UnsafeHeadVariable
    );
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

#[test]
fn datalog_v2_smurfing_aggregate_lattice_shortest_path_and_fail_closed_overflow() {
    use ::norn_datalog::v2::{
        AggOp, AggregateSpec, CmpOp, ColumnType, Expr, Guard, LatticeOp, TypedValue, V2Atom,
        V2Budget, V2Error, V2Literal, V2Predicate, V2Program, V2Rule, V2Term, evaluate_v2,
        validate_v2,
    };

    let var = |s: &str| V2Term::Var(s.to_owned());
    let atom = |p: &str, terms: Vec<V2Term>| V2Atom {
        predicate: p.to_owned(),
        terms,
    };

    let smurf_prog = V2Program {
        predicates: vec![
            V2Predicate {
                name: "transfer".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Text, ColumnType::Int],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "small_tx".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Text, ColumnType::Int],
                kind: RelationKind::Derived,
                lattice: None,
            },
            V2Predicate {
                name: "acct_sum".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Int],
                kind: RelationKind::Derived,
                lattice: None,
            },
            V2Predicate {
                name: "smurf_alert".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Int],
                kind: RelationKind::Derived,
                lattice: None,
            },
        ],
        rules: vec![
            V2Rule {
                id: "filter_small".to_owned(),
                head: atom("small_tx", vec![var("acct"), var("tx"), var("amt")]),
                body: vec![V2Literal::Positive(atom(
                    "transfer",
                    vec![var("acct"), var("tx"), var("amt")],
                ))],
                guards: vec![Guard::Compare {
                    lhs: Expr::Var {
                        name: "amt".to_owned(),
                    },
                    op: CmpOp::Lt,
                    rhs: Expr::Lit {
                        value: TypedValue::Int(10_000),
                    },
                }],
                aggregate: None,
            },
            V2Rule {
                id: "sum_small".to_owned(),
                head: atom("acct_sum", vec![var("acct"), var("total")]),
                body: vec![V2Literal::Positive(atom(
                    "small_tx",
                    vec![var("acct"), var("tx"), var("amt")],
                ))],
                guards: Vec::new(),
                aggregate: Some(AggregateSpec {
                    op: AggOp::Sum,
                    group_by: vec!["acct".to_owned()],
                    target: Some("amt".to_owned()),
                    output: "total".to_owned(),
                }),
            },
            V2Rule {
                id: "flag_smurf".to_owned(),
                head: atom("smurf_alert", vec![var("acct"), var("total")]),
                body: vec![V2Literal::Positive(atom(
                    "acct_sum",
                    vec![var("acct"), var("total")],
                ))],
                guards: vec![Guard::Compare {
                    lhs: Expr::Var {
                        name: "total".to_owned(),
                    },
                    op: CmpOp::Ge,
                    rhs: Expr::Lit {
                        value: TypedValue::Int(20_000),
                    },
                }],
                aggregate: None,
            },
        ],
    };

    let facts = std::collections::BTreeMap::from([(
        "transfer".to_owned(),
        vec![
            vec![
                TypedValue::Text("account_a".to_owned()),
                TypedValue::Text("t1".to_owned()),
                TypedValue::Int(9_000),
            ],
            vec![
                TypedValue::Text("account_a".to_owned()),
                TypedValue::Text("t2".to_owned()),
                TypedValue::Int(9_000),
            ],
            vec![
                TypedValue::Text("account_a".to_owned()),
                TypedValue::Text("t3".to_owned()),
                TypedValue::Int(5_000),
            ],
            vec![
                TypedValue::Text("account_b".to_owned()),
                TypedValue::Text("t4".to_owned()),
                TypedValue::Int(50_000),
            ],
        ],
    )]);

    let res = evaluate_v2(&smurf_prog, &facts, V2Budget::default(), true).unwrap();
    let expected = vec![
        TypedValue::Text("account_a".to_owned()),
        TypedValue::Int(23_000),
    ];
    norn_testkit::finite::check_property([false, true], |with_provenance| {
        let eval = evaluate_v2(&smurf_prog, &facts, V2Budget::default(), with_provenance).unwrap();
        assert_eq!(eval.tuples("smurf_alert"), &[expected.clone()]);
        if with_provenance {
            let witness = eval.explain("smurf_alert", &expected).expect("provenance");
            assert_eq!(witness.rule_id, "flag_smurf");
        } else {
            assert!(eval.explain("smurf_alert", &expected).is_none());
        }
    });
    assert_eq!(res.tuples("smurf_alert"), &[expected.clone()]);

    let sp_prog = V2Program {
        predicates: vec![
            V2Predicate {
                name: "edge".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Text, ColumnType::Int],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "dist".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Text, ColumnType::Int],
                kind: RelationKind::Derived,
                lattice: Some(LatticeOp::Min),
            },
        ],
        rules: vec![
            V2Rule {
                id: "base".to_owned(),
                head: atom("dist", vec![var("x"), var("y"), var("w")]),
                body: vec![V2Literal::Positive(atom(
                    "edge",
                    vec![var("x"), var("y"), var("w")],
                ))],
                guards: Vec::new(),
                aggregate: None,
            },
            V2Rule {
                id: "relax".to_owned(),
                head: atom("dist", vec![var("x"), var("z"), var("d")]),
                body: vec![
                    V2Literal::Positive(atom("dist", vec![var("x"), var("y"), var("d1")])),
                    V2Literal::Positive(atom("edge", vec![var("y"), var("z"), var("w")])),
                ],
                guards: vec![Guard::Bind {
                    var: "d".to_owned(),
                    expr: Expr::Add {
                        lhs: Box::new(Expr::Var {
                            name: "d1".to_owned(),
                        }),
                        rhs: Box::new(Expr::Var {
                            name: "w".to_owned(),
                        }),
                    },
                }],
                aggregate: None,
            },
        ],
    };
    let graph_facts = std::collections::BTreeMap::from([(
        "edge".to_owned(),
        vec![
            vec![
                TypedValue::Text("a".to_owned()),
                TypedValue::Text("b".to_owned()),
                TypedValue::Int(2),
            ],
            vec![
                TypedValue::Text("b".to_owned()),
                TypedValue::Text("c".to_owned()),
                TypedValue::Int(3),
            ],
            vec![
                TypedValue::Text("a".to_owned()),
                TypedValue::Text("c".to_owned()),
                TypedValue::Int(10),
            ],
            vec![
                TypedValue::Text("c".to_owned()),
                TypedValue::Text("a".to_owned()),
                TypedValue::Int(4),
            ],
        ],
    )]);
    let sp = evaluate_v2(&sp_prog, &graph_facts, V2Budget::default(), false).unwrap();
    assert!(sp.tuples("dist").contains(&vec![
        TypedValue::Text("a".to_owned()),
        TypedValue::Text("c".to_owned()),
        TypedValue::Int(5),
    ]));

    let ovf_facts = std::collections::BTreeMap::from([(
        "edge".to_owned(),
        vec![
            vec![
                TypedValue::Text("a".to_owned()),
                TypedValue::Text("b".to_owned()),
                TypedValue::Int(i64::MAX),
            ],
            vec![
                TypedValue::Text("b".to_owned()),
                TypedValue::Text("c".to_owned()),
                TypedValue::Int(1),
            ],
        ],
    )]);
    assert_eq!(
        evaluate_v2(&sp_prog, &ovf_facts, V2Budget::default(), false),
        Err(V2Error::ArithmeticOverflow {
            rule: "relax".to_owned()
        })
    );

    let bad_type_prog = V2Program {
        predicates: vec![
            V2Predicate {
                name: "a".to_owned(),
                columns: vec![ColumnType::Int],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "b".to_owned(),
                columns: vec![ColumnType::Text],
                kind: RelationKind::Derived,
                lattice: None,
            },
        ],
        rules: vec![V2Rule {
            id: "bad".to_owned(),
            head: atom("b", vec![var("x")]),
            body: vec![V2Literal::Positive(atom("a", vec![var("x")]))],
            guards: Vec::new(),
            aggregate: None,
        }],
    };
    assert!(matches!(
        validate_v2(&bad_type_prog),
        Err(V2Error::TypeMismatch { .. })
    ));

    let dec_mul_prog = V2Program {
        predicates: vec![
            V2Predicate {
                name: "pair".to_owned(),
                columns: vec![
                    ColumnType::Decimal { scale: 2 },
                    ColumnType::Decimal { scale: 2 },
                ],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "prod".to_owned(),
                columns: vec![ColumnType::Decimal { scale: 4 }],
                kind: RelationKind::Derived,
                lattice: None,
            },
        ],
        rules: vec![V2Rule {
            id: "mul".to_owned(),
            head: atom("prod", vec![var("p")]),
            body: vec![V2Literal::Positive(atom("pair", vec![var("a"), var("b")]))],
            guards: vec![Guard::Bind {
                var: "p".to_owned(),
                expr: Expr::Mul {
                    lhs: Box::new(Expr::Var {
                        name: "a".to_owned(),
                    }),
                    rhs: Box::new(Expr::Var {
                        name: "b".to_owned(),
                    }),
                },
            }],
            aggregate: None,
        }],
    };
    let dec_facts = std::collections::BTreeMap::from([(
        "pair".to_owned(),
        vec![vec![
            TypedValue::Decimal {
                unscaled: 120,
                scale: 2,
            },
            TypedValue::Decimal {
                unscaled: 200,
                scale: 2,
            },
        ]],
    )]);
    let dec_res = evaluate_v2(&dec_mul_prog, &dec_facts, V2Budget::default(), false).unwrap();
    assert_eq!(
        dec_res.tuples("prod"),
        &[vec![TypedValue::Decimal {
            unscaled: 24_000,
            scale: 4,
        }]]
    );

    let bad_agg_head = V2Program {
        predicates: vec![
            V2Predicate {
                name: "inp".to_owned(),
                columns: vec![ColumnType::Int],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "out".to_owned(),
                columns: vec![ColumnType::Int, ColumnType::Int],
                kind: RelationKind::Derived,
                lattice: None,
            },
        ],
        rules: vec![V2Rule {
            id: "bad_agg".to_owned(),
            head: atom("out", vec![var("x"), var("n")]),
            body: vec![V2Literal::Positive(atom("inp", vec![var("x")]))],
            guards: Vec::new(),
            aggregate: Some(AggregateSpec {
                op: AggOp::Count,
                group_by: Vec::new(),
                target: None,
                output: "n".to_owned(),
            }),
        }],
    };
    assert!(matches!(
        validate_v2(&bad_agg_head),
        Err(V2Error::UnboundVariable { .. })
    ));

    let neg_cycle_facts = std::collections::BTreeMap::from([(
        "edge".to_owned(),
        vec![
            vec![
                TypedValue::Text("a".to_owned()),
                TypedValue::Text("b".to_owned()),
                TypedValue::Int(-2),
            ],
            vec![
                TypedValue::Text("b".to_owned()),
                TypedValue::Text("a".to_owned()),
                TypedValue::Int(-2),
            ],
        ],
    )]);
    assert_eq!(
        evaluate_v2(&sp_prog, &neg_cycle_facts, V2Budget::default(), true),
        Err(V2Error::NegativeCycle {
            predicate: "dist".to_owned()
        })
    );

    let non_monotone_lattice = V2Program {
        predicates: sp_prog.predicates.clone(),
        rules: vec![
            sp_prog.rules[0].clone(),
            V2Rule {
                id: "bad_guard".to_owned(),
                head: atom("dist", vec![var("x"), var("z"), var("nd")]),
                body: vec![
                    V2Literal::Positive(atom("dist", vec![var("x"), var("y"), var("d")])),
                    V2Literal::Positive(atom("edge", vec![var("y"), var("z"), var("w")])),
                ],
                guards: vec![
                    Guard::Compare {
                        lhs: Expr::Var {
                            name: "d".to_owned(),
                        },
                        op: CmpOp::Ge,
                        rhs: Expr::Lit {
                            value: TypedValue::Int(5),
                        },
                    },
                    Guard::Bind {
                        var: "nd".to_owned(),
                        expr: Expr::Add {
                            lhs: Box::new(Expr::Var {
                                name: "d".to_owned(),
                            }),
                            rhs: Box::new(Expr::Var {
                                name: "w".to_owned(),
                            }),
                        },
                    },
                ],
                aggregate: None,
            },
        ],
    };
    assert!(matches!(
        validate_v2(&non_monotone_lattice),
        Err(V2Error::InvalidLattice { .. })
    ));

    let chain_len = 120_i64;
    let chain_edges: Vec<Vec<TypedValue>> = (0..chain_len)
        .map(|i| {
            vec![
                TypedValue::Text(format!("n{i}")),
                TypedValue::Text(format!("n{}", i + 1)),
                TypedValue::Int(1),
            ]
        })
        .collect();
    let chain_prog = V2Program {
        predicates: vec![
            V2Predicate {
                name: "edge".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Text, ColumnType::Int],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "seed".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Int],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "reach_dist".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Int],
                kind: RelationKind::Derived,
                lattice: Some(LatticeOp::Min),
            },
        ],
        rules: vec![
            V2Rule {
                id: "init".to_owned(),
                head: atom("reach_dist", vec![var("x"), var("d")]),
                body: vec![V2Literal::Positive(atom("seed", vec![var("x"), var("d")]))],
                guards: Vec::new(),
                aggregate: None,
            },
            V2Rule {
                id: "step".to_owned(),
                head: atom("reach_dist", vec![var("y"), var("nd")]),
                body: vec![
                    V2Literal::Positive(atom("reach_dist", vec![var("x"), var("d")])),
                    V2Literal::Positive(atom("edge", vec![var("x"), var("y"), var("w")])),
                ],
                guards: vec![Guard::Bind {
                    var: "nd".to_owned(),
                    expr: Expr::Add {
                        lhs: Box::new(Expr::Var {
                            name: "d".to_owned(),
                        }),
                        rhs: Box::new(Expr::Var {
                            name: "w".to_owned(),
                        }),
                    },
                }],
                aggregate: None,
            },
        ],
    };
    let chain_facts = std::collections::BTreeMap::from([
        (
            "seed".to_owned(),
            vec![vec![TypedValue::Text("n0".to_owned()), TypedValue::Int(0)]],
        ),
        ("edge".to_owned(), chain_edges),
    ]);
    let chain_res = evaluate_v2(&chain_prog, &chain_facts, V2Budget::default(), false).unwrap();
    assert_eq!(chain_res.tuples("reach_dist").len(), 121);
    assert!(
        chain_res.work < 5_000,
        "semi-naive indexed work={}",
        chain_res.work
    );
}
