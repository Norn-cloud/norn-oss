use super::programs::{bin, env, int, list_of, opt, row, v};
use norn_core::fuel::V2_RULE_FUEL;
use norn_core::{
    EvalExit, EvalReport, ValidatedInputs, Value, admit_core, eval, eval_reference,
    eval_with_budget,
};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, ListQuery, Literal, Op, Param};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId};
use norn_ir::v2::ty::CoreType;
use std::collections::BTreeMap;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn bind(id: u32, ty: CoreType, op: Op) -> Let {
    Let { id: v(id), ty, op }
}

fn program(types: Vec<CoreType>, lets: Vec<Let>) -> Test<CoreProgram> {
    let mut params = IdxVec::new();
    for (i, ty) in types.into_iter().enumerate() {
        params.push(Param {
            name: format!("input{i}"),
            ty,
        })?;
    }
    let result = lets.last().ok_or("missing output")?.id;
    Ok(CoreProgram {
        params,
        tables: IdxVec::new(),
        body: Block { lets, result },
    })
}

fn run(p: CoreProgram, input: Vec<Value>) -> Test<EvalReport> {
    let json = serde_json::to_string(&p)?;
    let wire = serde_json::from_str::<CoreProgram>(&json)?;
    assert_eq!(wire, p);
    let admitted = admit_core(wire, &env(V2_RULE_FUEL))?;
    let inputs = ValidatedInputs::new(&admitted, input, BTreeMap::new())?;
    let report = eval(&admitted, &inputs)?;
    assert_eq!(report, eval_reference(&admitted, &inputs, V2_RULE_FUEL)?);
    assert!(report.fuel_used <= admitted.report().cost_bound);
    assert_eq!(
        eval_with_budget(&admitted, &inputs, report.fuel_used.saturating_sub(1))?.exit,
        EvalExit::OutOfFuel
    );
    Ok(report)
}

fn param(id: u32) -> Op {
    Op::Param {
        param: ParamId::from_raw(id),
    }
}

fn number() -> CoreType {
    int(-10, 200)
}

fn fields(names: &[&str]) -> CoreType {
    CoreType::Record {
        members: names
            .iter()
            .map(|name| ((*name).into(), number()))
            .collect(),
    }
}

fn item(values: &[(&str, i64)]) -> Value {
    Value::Record(
        values
            .iter()
            .map(|(name, n)| ((*name).into(), Value::Int(*n)))
            .collect(),
    )
}

fn key_query(query: ListQuery, ty: CoreType) -> Test<CoreProgram> {
    let records = list_of(fields(&["a", "b", "v"]), 100);
    let key = fields(&["a", "b"]);
    program(
        vec![records.clone(), key.clone()],
        vec![
            bind(0, records, param(0)),
            bind(1, key, param(1)),
            bind(2, ty, Op::ListQuery { list: v(0), query }),
        ],
    )
}

#[test]
fn missing_and_ambiguous_keys_never_pick_a_row() -> Test {
    let lookup = key_query(
        ListQuery::Lookup {
            key: v(1),
            select: vec!["v".into()],
        },
        opt(fields(&["v"])),
    )?;
    let count = key_query(
        ListQuery::DistinctCount {
            fields: vec!["a".into(), "b".into()],
        },
        number(),
    )?;
    let has = key_query(ListQuery::HasKey { key: v(1) }, CoreType::Bool)?;
    let rows = Value::List(vec![
        item(&[("a", 1), ("b", 2), ("v", 20)]),
        item(&[("a", 1), ("b", 2), ("v", 30)]),
        item(&[("a", 2), ("b", 1), ("v", 40)]),
    ]);
    for (first, second, present, projection) in [
        (1, 2, true, Value::None),
        (2, 1, true, Value::Some(Box::new(item(&[("v", 40)])))),
        (1, 1, false, Value::None),
    ] {
        let input = vec![rows.clone(), item(&[("b", second), ("a", first)])];
        assert_eq!(
            run(lookup.clone(), input.clone())?.exit,
            EvalExit::Value(projection)
        );
        assert_eq!(
            run(has.clone(), input.clone())?.exit,
            EvalExit::Value(Value::Bool(present))
        );
        assert_eq!(
            run(count.clone(), input)?.exit,
            EvalExit::Value(Value::Int(2))
        );
    }
    for bad in [
        vec![],
        vec!["a".to_owned(), "a".to_owned()],
        vec!["absent".to_owned()],
    ] {
        assert!(
            admit_core(
                key_query(ListQuery::DistinctCount { fields: bad }, number())?,
                &env(V2_RULE_FUEL)
            )
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn positional_read_preserves_order_and_absence() -> Test {
    let list = list_of(number(), 100);
    let p = program(
        vec![list.clone(), number()],
        vec![
            bind(0, list, param(0)),
            bind(1, number(), param(1)),
            bind(
                2,
                opt(number()),
                Op::ListQuery {
                    list: v(0),
                    query: ListQuery::At { index: v(1) },
                },
            ),
        ],
    )?;
    for (at, expected) in [(-1, None), (0, Some(12)), (1, Some(8)), (2, None)] {
        let input = vec![
            Value::List(vec![Value::Int(12), Value::Int(8)]),
            Value::Int(at),
        ];
        assert_eq!(
            run(p.clone(), input)?.exit,
            EvalExit::Value(expected.map_or(Value::None, |n| Value::Some(Box::new(Value::Int(n)))))
        );
    }
    Ok(())
}

#[test]
fn membership_charges_one_index_per_immutable_input_and_execution() -> Test {
    let list = list_of(number(), 100);
    let p = program(
        vec![list.clone(), list.clone()],
        vec![
            bind(0, list.clone(), param(0)),
            bind(
                1,
                CoreType::Bool,
                Op::Const {
                    value: Literal::Bool(true),
                },
            ),
            bind(
                2,
                CoreType::Bool,
                Op::Fold {
                    list: v(0),
                    init: v(1),
                    acc: v(3),
                    elem: v(4),
                    step: Block {
                        lets: vec![
                            bind(5, list, param(1)),
                            bind(
                                6,
                                CoreType::Bool,
                                Op::ListQuery {
                                    list: v(5),
                                    query: ListQuery::HasKey { key: v(4) },
                                },
                            ),
                            bind(7, CoreType::Bool, bin(BinOp::And, v(3), v(6))),
                        ],
                        result: v(7),
                    },
                },
            ),
        ],
    )?;
    let all = Value::List((0..100).map(Value::Int).collect());
    let bound = 106_u64 + 100 * (2 + 2 + 10 + 4) + 100 * (7 + 1);
    let core = admit_core(p.clone(), &env(V2_RULE_FUEL))?;
    assert_eq!(core.report().cost_bound, bound);
    let full = run(p.clone(), vec![all.clone(), all.clone()])?;
    assert_eq!(
        (full.exit, full.fuel_used),
        (EvalExit::Value(Value::Bool(true)), bound)
    );
    let missing = ValidatedInputs::new(
        &core,
        vec![all.clone(), Value::List(vec![])],
        BTreeMap::new(),
    )?;
    let hit = ValidatedInputs::new(&core, vec![all.clone(), all], BTreeMap::new())?;
    assert_eq!(eval(&core, &hit)?.exit, EvalExit::Value(Value::Bool(true)));
    assert_eq!(
        eval(&core, &missing)?.exit,
        EvalExit::Value(Value::Bool(false))
    );
    let mut unstable = p;
    let Op::Fold { step, .. } = &mut unstable.body.lets.last_mut().ok_or("fold")?.op else {
        return Err("unbound fold".into());
    };
    step.lets.first_mut().ok_or("list")?.op = Op::List { items: vec![v(4)] };
    assert!(admit_core(unstable, &env(V2_RULE_FUEL)).is_err());
    Ok(())
}

#[test]
fn agreement_observes_surviving_members_and_nested_reads() -> Test {
    let list = list_of(fields(&["group", "value"]), 100);
    let selected = row("selected");
    let p = program(
        vec![list.clone()],
        vec![
            bind(0, list, param(0)),
            bind(
                1,
                CoreType::Bool,
                Op::AgreeBy {
                    list: v(0),
                    fields: vec!["group".into()],
                    elem: v(2),
                    step: Block {
                        lets: vec![
                            bind(
                                3,
                                CoreType::Bool,
                                Op::Read {
                                    path: selected.clone(),
                                },
                            ),
                            bind(
                                4,
                                opt(number()),
                                Op::If {
                                    cond: v(3),
                                    then: Block {
                                        lets: vec![bind(
                                            5,
                                            number(),
                                            Op::Field {
                                                record: v(2),
                                                field: "value".into(),
                                            },
                                        )],
                                        result: v(5),
                                    },
                                    otherwise: Block {
                                        lets: vec![bind(
                                            6,
                                            opt(number()),
                                            Op::Const {
                                                value: Literal::None,
                                            },
                                        )],
                                        result: v(6),
                                    },
                                },
                            ),
                        ],
                        result: v(4),
                    },
                },
            ),
        ],
    )?;
    let core = admit_core(p, &env(V2_RULE_FUEL))?;
    for (include, last, expected) in [(true, 1, true), (true, 2, false), (false, 2, true)] {
        let rows = Value::List(vec![
            item(&[("group", 2), ("value", 2)]),
            item(&[("group", 1), ("value", 1)]),
            item(&[("group", 1), ("value", last)]),
        ]);
        let data = ValidatedInputs::new(
            &core,
            vec![rows],
            BTreeMap::from([(selected.clone(), Value::Bool(include))]),
        )?;
        let report = eval(&core, &data)?;
        assert_eq!(report, eval_reference(&core, &data, V2_RULE_FUEL)?);
        assert_eq!(report.exit, EvalExit::Value(Value::Bool(expected)));
        assert_eq!(
            report.executed_reads.reads,
            std::collections::BTreeSet::from([selected.clone()])
        );
    }
    Ok(())
}
