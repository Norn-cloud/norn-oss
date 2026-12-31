use super::super::programs::{arm, bin, int, ite, list_of, opt, row, v};
use super::{
    AdmittedCore, CoreProgram, CoreType, EvalExit, EvalReport, EvalScratch, Footprint, TrapKind,
    ValidatedInputs, Value, admit_core, env, eval, eval_batch, eval_batch_bound,
    eval_bound_with_scratch, eval_elided, eval_with_budget, eval_with_scratch,
};
use norn_ir::v2::core::{BinOp, Block, Let, Op, TrapSite};
use norn_ir::v2::idx::IdxVec;
use norn_ir::v2::matching::{HitPolicyV3, MatchTable, Pat};
use std::collections::BTreeMap;

fn bind(id: u32, ty: CoreType, op: Op) -> Let {
    Let { id: v(id), ty, op }
}

fn read(id: u32, path: &str, ty: CoreType) -> Let {
    bind(id, ty, Op::Read { path: row(path) })
}

fn block(lets: Vec<Let>) -> Block {
    Block {
        result: lets.last().unwrap().id,
        lets,
    }
}

fn source(lets: Vec<Let>) -> CoreProgram {
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: block(lets),
    }
}

fn check_reports(core: &AdmittedCore, rows: &[ValidatedInputs], expected: &[EvalReport]) {
    let mut scratch = EvalScratch::new();
    let bound = core.bind_proven_elision();
    for (data, report) in rows.iter().zip(expected) {
        assert_eq!(
            &super::eval_reference(core, data, u64::MAX).unwrap(),
            report
        );
        assert_eq!(&eval(core, data).unwrap(), report);
        assert_eq!(
            &eval_with_scratch(core, data, &mut scratch).unwrap(),
            report
        );
        assert_eq!(
            &eval_bound_with_scratch(core, data, &bound, &mut scratch).unwrap(),
            report
        );
        assert_eq!(
            &eval_elided(core, data, &core.elision_certificate()).unwrap(),
            report
        );
    }
    assert_eq!(eval_batch(core, rows).unwrap(), expected);
    assert_eq!(eval_batch_bound(core, rows, &bound).unwrap(), expected);
}

#[test]
fn branch_observations_follow_the_selected_source_path() {
    let branch = |id, name| block(vec![read(id, name, int(-64, 64))]);
    let program = source(vec![
        bind(
            7,
            CoreType::Bool,
            Op::Exists {
                path: row("present"),
            },
        ),
        bind(
            3,
            int(-64, 64),
            ite(v(7), branch(19, "upper"), branch(11, "lower")),
        ),
    ]);
    let core = admit_core(program, &env(6)).unwrap();
    let mut batch = Vec::new();
    let mut expected = Vec::new();
    super::super::check_property(0_i64..=64, |lane| {
        let mut values = BTreeMap::from([
            (row("upper"), Value::Int(lane)),
            (row("lower"), Value::Int(lane.saturating_neg())),
        ]);
        if lane.rem_euclid(2) == 0 {
            values.insert(row("present"), Value::Bool(false));
        }
        let selected = if values.contains_key(&row("present")) {
            row("upper")
        } else {
            row("lower")
        };
        let value = values[&selected].clone();
        let data = ValidatedInputs::new(&core, vec![], values).unwrap();
        let mut paths = Footprint::default();
        for limit in 0_u64..=6 {
            if limit == 2 {
                paths.exists.insert(row("present"));
            }
            if limit == 6 {
                paths.reads.insert(selected.clone());
            }
            let report = eval_with_budget(&core, &data, limit).unwrap();
            assert_eq!(report.executed_reads, paths);
            assert_eq!(
                report.fuel_used,
                match limit {
                    0 | 1 => 2,
                    2 | 3 => 4,
                    _ => 6,
                }
            );
            assert_eq!(
                report.exit,
                if limit < 6 {
                    EvalExit::OutOfFuel
                } else {
                    EvalExit::Value(value.clone())
                }
            );
            if limit == 6 {
                expected.push(report);
            }
        }
        batch.push(data);
    });
    check_reports(&core, &batch, &expected);
}

#[test]
fn trapped_lanes_stop_before_the_next_read() {
    let program = source(vec![
        read(11, "first", int(0, 3)),
        bind(5, int(0, 3), bin(BinOp::Add, v(11), v(11))),
        read(8, "last", CoreType::Bool),
    ]);
    let core = admit_core(program, &env(12)).unwrap();
    let mut batch = Vec::new();
    let mut expected = Vec::new();
    super::super::check_property(0_i64..=3, |n| {
        let values = BTreeMap::from([
            (row("first"), Value::Int(n)),
            (row("last"), Value::Bool(n == 1)),
        ]);
        let data = ValidatedInputs::new(&core, vec![], values).unwrap();
        let report = eval(&core, &data).unwrap();
        let mut paths = Footprint::default();
        paths.reads.insert(row("first"));
        if n > 1 {
            assert_eq!(
                report.exit,
                EvalExit::Trap(TrapSite {
                    at: v(5),
                    kind: TrapKind::OutOfRange
                })
            );
            assert_eq!(report.fuel_used, 4);
            assert_eq!(eval_with_budget(&core, &data, 4).unwrap(), report);
        } else {
            paths.reads.insert(row("last"));
            assert_eq!(report.exit, EvalExit::Value(Value::Bool(n == 1)));
            assert_eq!(report.fuel_used, 6);
        }
        assert_eq!(report.executed_reads, paths);
        expected.push(report);
        batch.push(data);
    });
    check_reports(&core, &batch, &expected);
}

#[test]
fn missing_values_and_presence_probes_have_separate_masks() {
    let mut lets = Vec::new();
    for id in (0_u32..=128).rev() {
        let path = row(&format!("field{id:03}"));
        lets.push(bind(id, CoreType::Bool, Op::Exists { path }));
    }
    for id in [63_u32, 64, 127, 128] {
        lets.push(read(
            id.saturating_add(130),
            &format!("field{id:03}"),
            opt(CoreType::Bool),
        ));
    }
    let core = admit_core(source(lets), &env(300)).unwrap();
    let data = ValidatedInputs::new(&core, vec![], BTreeMap::new()).unwrap();
    super::super::check_property(0_u64..=270, |limit| {
        let report = eval_with_budget(&core, &data, limit).unwrap();
        let mut paths = Footprint::default();
        for id in (0_u32..=128)
            .rev()
            .take(usize::try_from(limit.checked_div(2).unwrap()).unwrap())
        {
            paths.exists.insert(row(&format!("field{id:03}")));
        }
        for (cost, id) in [(261_u64, 63_u32), (264, 64), (267, 127), (270, 128)] {
            if limit >= cost {
                paths.reads.insert(row(&format!("field{id:03}")));
            }
        }
        let attempted = (2_u64..=258)
            .step_by(2)
            .chain([261, 264, 267, 270])
            .find(|charge| *charge > limit)
            .unwrap_or(270);
        assert_eq!(report.fuel_used, attempted);
        assert_eq!(report.executed_reads, paths);
        assert_eq!(
            report.exit,
            if limit == 270 {
                EvalExit::Value(Value::None)
            } else {
                EvalExit::OutOfFuel
            }
        );
    });
}

#[test]
fn matching_keeps_failed_guard_reads_and_only_entered_bodies() {
    use HitPolicyV3::{Collect, First, Unique};
    super::super::check_property([First, Unique, Collect], |policy| {
        let mut arms = IdxVec::new();
        let leaf = |id, name| block(vec![read(id, name, CoreType::Bool)]);
        let (pat, guard) = if policy == Unique {
            (Pat::Bool { value: false }, None)
        } else {
            (Pat::Wild, Some(leaf(15, "guard")))
        };
        arms.push(arm(pat, guard, leaf(9, "left"))).unwrap();
        arms.push(arm(Pat::Bool { value: true }, None, leaf(6, "right")))
            .unwrap();
        let mut tables = IdxVec::new();
        let table = tables
            .push(MatchTable {
                hit_policy: policy,
                columns: vec![CoreType::Bool],
                arms,
            })
            .unwrap();
        let ty = if policy == Collect {
            list_of(CoreType::Bool, 2)
        } else {
            CoreType::Bool
        };
        let mut program = source(vec![
            read(4, "probe", CoreType::Bool),
            bind(
                5,
                ty,
                Op::Match {
                    table,
                    scrutinees: vec![v(4)],
                },
            ),
        ]);
        program.tables = tables;
        let core = admit_core(program, &env(20)).unwrap();
        let mut values = BTreeMap::from([
            (row("probe"), Value::Bool(true)),
            (row("left"), Value::Bool(false)),
            (row("right"), Value::Bool(true)),
        ]);
        let mut paths = Footprint::default();
        paths.reads.extend([row("probe"), row("right")]);
        if policy != Unique {
            values.insert(row("guard"), Value::Bool(false));
            paths.reads.insert(row("guard"));
        }
        let data = ValidatedInputs::new(&core, vec![], values).unwrap();
        let report = eval(&core, &data).unwrap();
        assert_eq!(report.executed_reads, paths);
        assert_eq!(
            report.fuel_used,
            match policy {
                First => 10,
                Unique => 8,
                Collect => 12,
            }
        );
        let charges: &[u64] = match policy {
            First => &[2, 4, 5, 7, 8, 10],
            Unique => &[2, 4, 5, 6, 8],
            Collect => &[2, 6, 7, 9, 10, 12],
        };
        for limit in 0..report.fuel_used {
            let partial = eval_with_budget(&core, &data, limit).unwrap();
            let mut observed = Footprint::default();
            if limit >= 2 {
                observed.reads.insert(row("probe"));
            }
            if (policy == First && limit >= 7) || (policy == Collect && limit >= 9) {
                observed.reads.insert(row("guard"));
            }
            assert_eq!(partial.executed_reads, observed);
            assert_eq!(
                partial.fuel_used,
                *charges.iter().find(|cost| **cost > limit).unwrap()
            );
            assert_eq!(partial.exit, EvalExit::OutOfFuel);
        }
        check_reports(
            &core,
            std::slice::from_ref(&data),
            std::slice::from_ref(&report),
        );
        let value = Value::Bool(true);
        assert_eq!(
            report.exit,
            EvalExit::Value(if policy == Collect {
                Value::List(vec![value])
            } else {
                value
            })
        );
    });
}

#[test]
fn complete_observations_require_both_components() {
    super::super::check_property(
        [("a", false), ("b", false), ("a", true), ("b", true)],
        |(probe, reverse)| {
            let mut lets = vec![
                read(7, "a", CoreType::Bool),
                bind(3, CoreType::Bool, Op::Exists { path: row(probe) }),
            ];
            if reverse {
                lets.reverse();
            }
            let program = source(lets);
            for budget in 0..=4 {
                let core = admit_core(program.clone(), &env(budget)).unwrap();
                let mut batch = Vec::new();
                let mut expected = Vec::new();
                for lane in 0..8 {
                    let a = lane % 2 == 0;
                    let b = lane < 4;
                    let mut values = BTreeMap::from([(row("a"), Value::Bool(a))]);
                    if probe == "b" && b {
                        values.insert(row("b"), Value::Bool(false));
                    }
                    let data = ValidatedInputs::new(&core, vec![], values).unwrap();
                    let mut paths = Footprint::default();
                    if budget >= if reverse { 4 } else { 2 } {
                        paths.reads.insert(row("a"));
                    }
                    if budget >= if reverse { 2 } else { 4 } {
                        paths.exists.insert(row(probe));
                    }
                    let report = eval(&core, &data).unwrap();
                    assert_eq!(report.fuel_used, if budget < 2 { 2 } else { 4 });
                    assert_eq!(report.executed_reads, paths);
                    assert_eq!(
                        report.exit,
                        if budget < 4 {
                            EvalExit::OutOfFuel
                        } else {
                            EvalExit::Value(Value::Bool(if reverse {
                                a
                            } else {
                                probe == "a" || b
                            }))
                        }
                    );
                    batch.push(data);
                    expected.push(report);
                }
                check_reports(&core, &batch, &expected);
                if budget == 4 {
                    let lanes = eval_batch(&core, &batch).unwrap();
                    for (report, lane) in expected.iter().zip(&lanes) {
                        assert!(
                            std::ptr::eq(
                                report.executed_reads.as_ref(),
                                lane.executed_reads.as_ref()
                            ),
                            "complete observations must share storage"
                        );
                    }
                }
            }
        },
    );
}

#[test]
fn divergent_paths_exceed_one_observation_word() {
    let arm = |base: u32| {
        block(
            (base..base.saturating_add(40))
                .map(|id| read(id, &format!("field{id:03}"), int(0, 100)))
                .collect(),
        )
    };
    let core = admit_core(
        source(vec![
            read(0, "choose", CoreType::Bool),
            bind(1, int(0, 100), ite(v(0), arm(2), arm(42))),
        ]),
        &env(84),
    )
    .unwrap();
    let mut batch = Vec::new();
    let mut expected = Vec::new();
    super::super::check_property(0_u32..8, |lane| {
        let first = lane % 2 == 0;
        let mut values = BTreeMap::from([(row("choose"), Value::Bool(first))]);
        let mut paths = Footprint::default();
        paths.reads.insert(row("choose"));
        for id in 2_u32..82 {
            let path = row(&format!("field{id:03}"));
            values.insert(path.clone(), Value::Int(i64::from(id)));
            if first == (id < 42) {
                paths.reads.insert(path);
            }
        }
        let data = ValidatedInputs::new(&core, vec![], values).unwrap();
        let report = eval(&core, &data).unwrap();
        assert_eq!(report.fuel_used, 84);
        assert_eq!(report.executed_reads, paths);
        assert_eq!(
            report.exit,
            EvalExit::Value(Value::Int(if first { 41 } else { 81 }))
        );
        expected.push(report);
        batch.push(data);
    });
    check_reports(&core, &batch, &expected);
}

#[test]
fn overflow_in_a_branch_stops_before_the_merge() {
    let wide = int(i64::MIN, i64::MAX);
    let add = block(vec![
        read(21, "x", wide.clone()),
        read(17, "y", wide.clone()),
        bind(12, wide.clone(), bin(BinOp::Add, v(21), v(17))),
    ]);
    let other = block(vec![read(5, "z", wide.clone())]);
    let program = source(vec![
        read(9, "take", CoreType::Bool),
        bind(2, wide, ite(v(9), add, other)),
        read(8, "after", CoreType::Bool),
    ]);
    let core = admit_core(program, &env(16)).unwrap();
    super::super::check_property([true, false], |all_trap| {
        let mut batch = Vec::new();
        let mut expected = Vec::new();
        for lane in 0..65 {
            let take = all_trap || lane % 3 != 0;
            let over = all_trap || lane % 2 == 0;
            let data = ValidatedInputs::new(
                &core,
                vec![],
                BTreeMap::from([
                    (row("take"), Value::Bool(take)),
                    (row("x"), Value::Int(if over { i64::MAX } else { 0 })),
                    (row("y"), Value::Int(1)),
                    (row("z"), Value::Int(2)),
                    (row("after"), Value::Bool(over)),
                ]),
            )
            .unwrap();
            let mut paths = Footprint::default();
            paths.reads.insert(row("take"));
            if take {
                paths.reads.extend([row("x"), row("y")]);
            } else {
                paths.reads.insert(row("z"));
            }
            let report = eval(&core, &data).unwrap();
            if take && over {
                assert_eq!(
                    report.exit,
                    EvalExit::Trap(TrapSite {
                        at: v(12),
                        kind: TrapKind::Overflow
                    })
                );
                assert_eq!(report.fuel_used, 10);
            } else {
                paths.reads.insert(row("after"));
                assert_eq!(report.exit, EvalExit::Value(Value::Bool(over)));
                assert_eq!(report.fuel_used, if take { 12 } else { 8 });
            }
            assert_eq!(report.executed_reads, paths);
            expected.push(report);
            batch.push(data);
        }
        check_reports(&core, &batch, &expected);
    });
}

#[test]
fn path_indices_retain_their_values_across_words() {
    super::super::check_property([63_u32, 64, 127, 128], |last| {
        let mut values = BTreeMap::new();
        let mut paths = Footprint::default();
        let mut lets = Vec::new();
        for id in 0..=last {
            let name = format!("field{id:03}");
            lets.push(read(id, &name, int(0, 128)));
            values.insert(row(&name), Value::Int(i64::from(id)));
            paths.reads.insert(row(&name));
        }
        let core = admit_core(source(lets), &env(300)).unwrap();
        let data = ValidatedInputs::new(&core, vec![], values).unwrap();
        let report = eval(&core, &data).unwrap();
        assert_eq!(report.exit, EvalExit::Value(Value::Int(i64::from(last))));
        assert_eq!(report.executed_reads, paths);
        assert_eq!(
            report.fuel_used,
            u64::from(last).saturating_add(1).saturating_mul(2)
        );
        check_reports(&core, &vec![data; 8], &vec![report; 8]);
    });
}

#[test]
fn signed_comparisons_charge_both_operands() {
    use norn_ir::v2::core::{
        BinOp::{Eq, Ge, Gt, Le, Lt, Ne},
        Literal, Param,
    };
    super::super::check_property([i64::MIN, -1, 0, 1, i64::MAX], |x| {
        for y in [i64::MIN, 0, i64::MAX] {
            for (fun, answer) in [
                (Eq, x == y),
                (Ne, x != y),
                (Lt, x < y),
                (Le, x <= y),
                (Gt, x > y),
                (Ge, x >= y),
            ] {
                for kind in 0_u8..=3 {
                    let wide = int(i64::MIN, i64::MAX);
                    let mut declarations = IdxVec::new();
                    let mut params = Vec::new();
                    let mut values = BTreeMap::from([(row("z"), Value::Int(x))]);
                    let right = match kind {
                        0 => Op::Const {
                            value: Literal::Int(y),
                        },
                        1 => {
                            params.push(Value::Int(y));
                            Op::Param {
                                param: declarations
                                    .push(Param {
                                        name: "rhs".into(),
                                        ty: wide.clone(),
                                    })
                                    .unwrap(),
                            }
                        }
                        2 => {
                            values.insert(row("a"), Value::Int(y));
                            Op::Read { path: row("a") }
                        }
                        _ => Op::Read { path: row("z") },
                    };
                    let mut program = source(vec![
                        read(31, "z", wide.clone()),
                        bind(4, wide, right),
                        bind(
                            19,
                            CoreType::Bool,
                            bin(fun, v(31), if kind == 3 { v(31) } else { v(4) }),
                        ),
                    ]);
                    program.params = declarations;
                    let core = admit_core(program, &env(8)).unwrap();
                    let data = ValidatedInputs::new(&core, params, values).unwrap();
                    let result = if kind == 3 {
                        matches!(fun, Eq | Le | Ge)
                    } else {
                        answer
                    };
                    let mut paths = Footprint::default();
                    for budget in 0_u64..=8 {
                        if budget == 2 {
                            paths.reads.insert(row("z"));
                        }
                        if budget == 4 && kind == 2 {
                            paths.reads.insert(row("a"));
                        }
                        let report = eval_with_budget(&core, &data, budget).unwrap();
                        assert_eq!(
                            report.fuel_used,
                            match budget {
                                0 | 1 => 2,
                                2 | 3 => 4,
                                _ => 8,
                            }
                        );
                        assert_eq!(report.executed_reads, paths);
                        assert_eq!(
                            report.exit,
                            if budget < 8 {
                                EvalExit::OutOfFuel
                            } else {
                                EvalExit::Value(Value::Bool(result))
                            }
                        );
                        assert_eq!(super::eval_reference(&core, &data, budget).unwrap(), report);
                    }
                }
            }
        }
    });
}

#[test]
fn ordered_input_slots_reject_wrong_missing_and_repeated_values() {
    use norn_core::ContractError;
    let core = admit_core(
        source(vec![
            read(3, "a", CoreType::Bool),
            bind(14, CoreType::Bool, Op::Exists { path: row("a") }),
            read(1, "b", opt(CoreType::Bool)),
            read(12, "c", int(0, 5)),
        ]),
        &env(10),
    )
    .unwrap();
    let (a, b, c) = (row("a"), row("b"), row("c"));
    super::super::check_property(0_i64..=5, |x| {
        let first = (&a, Value::Bool(x == 0));
        let last = (&c, Value::Int(x));
        let inputs = |values| ValidatedInputs::from_ordered_reads(&core, vec![], values);
        let valid = inputs(vec![first.clone(), last.clone()]).unwrap();
        assert_eq!(
            eval(&core, &valid).unwrap().exit,
            EvalExit::Value(Value::Int(x))
        );
        assert_eq!(
            inputs(vec![first.clone()]),
            Err(ContractError::MissingRead(c.clone()))
        );
        assert_eq!(
            inputs(vec![last.clone(), first.clone()]),
            Err(ContractError::UnexpectedRead(a.clone()))
        );
        assert_eq!(
            inputs(vec![first.clone(), first.clone(), last.clone()]),
            Err(ContractError::UnexpectedRead(a.clone()))
        );
        assert_eq!(
            inputs(vec![first, (&b, Value::Int(x)), last]),
            Err(ContractError::ReadValue(b.clone()))
        );
    });
}
