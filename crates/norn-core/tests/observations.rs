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
