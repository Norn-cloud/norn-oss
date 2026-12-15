use std::collections::BTreeMap;
use std::hint::black_box;
use std::io::{self, Write};
use std::time::Instant;

use norn_core::{CoreEnv, EvalExit, Totality, ValidatedInputs, admit_core, eval};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, ReadSource};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};

const PAIRS: u32 = 128;
const ADMISSIONS: u32 = 100;
const EVALUATIONS: u32 = 5_000;
const RULE_EVALUATIONS: u32 = 20_000;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn program() -> Result<CoreProgram, Box<dyn std::error::Error>> {
    let ty = CoreType::Int(IntRange { lo: 0, hi: 1 });
    let mut lets = vec![Let {
        id: ValueId::from_raw(0),
        ty: ty.clone(),
        op: Op::Const {
            value: Literal::Int(0),
        },
    }];
    let mut current = ValueId::from_raw(0);
    for pair in 0..PAIRS {
        for (offset, (fun, value)) in [(BinOp::Add, 1_i64), (BinOp::Sub, 1_i64)]
            .into_iter()
            .enumerate()
        {
            let pair_base = pair
                .checked_mul(4)
                .ok_or_else(|| invalid("let id overflow"))?;
            let offset = u32::try_from(offset).map_err(|_| invalid("let offset overflow"))?;
            let offset_base = offset
                .checked_mul(2)
                .ok_or_else(|| invalid("let id overflow"))?;
            let constant_id = 1_u32
                .checked_add(pair_base)
                .and_then(|base| base.checked_add(offset_base))
                .ok_or_else(|| invalid("let id overflow"))?;
            let constant = ValueId::from_raw(constant_id);
            lets.push(Let {
                id: constant,
                ty: CoreType::Int(IntRange {
                    lo: value,
                    hi: value,
                }),
                op: Op::Const {
                    value: Literal::Int(value),
                },
            });
            let result_id = constant_id
                .checked_add(1)
                .ok_or_else(|| invalid("let id overflow"))?;
            let result = ValueId::from_raw(result_id);
            lets.push(Let {
                id: result,
                ty: match fun {
                    BinOp::Add => CoreType::Int(IntRange { lo: 1, hi: 2 }),
                    BinOp::Sub => ty.clone(),
                    _ => return Err(invalid("unexpected arithmetic benchmark operation").into()),
                },
                op: Op::Bin {
                    fun,
                    lhs: current,
                    rhs: constant,
                },
            });
            current = result;
        }
    }
    Ok(CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets,
            result: current,
        },
    })
}

fn simple_rule() -> CoreProgram {
    let value = ValueId::from_raw(0);
    let limit = ValueId::from_raw(1);
    let result = ValueId::from_raw(2);
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: value,
                    ty: CoreType::Int(IntRange { lo: 0, hi: 2 }),
                    op: Op::Read {
                        path: ReadPath {
                            alias: "account".to_owned(),
                            hops: Vec::new(),
                            property: norn_ir::PropertyId("balance".to_owned()),
                        },
                    },
                },
                Let {
                    id: limit,
                    ty: CoreType::Int(IntRange { lo: 2, hi: 2 }),
                    op: Op::Const {
                        value: Literal::Int(2),
                    },
                },
                Let {
                    id: result,
                    ty: CoreType::Bool,
                    op: Op::Bin {
                        fun: BinOp::Lt,
                        lhs: value,
                        rhs: limit,
                    },
                },
            ],
            result,
        },
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = program()?;
    let env = CoreEnv {
        aliases: BTreeMap::new(),
        budget: 1_000_000,
    };

    let prepare_start = Instant::now();
    for _ in 0..ADMISSIONS {
        let admitted = admit_core(source.clone(), &env)?;
        if admitted.totality() != Totality::Total {
            return Err(invalid("typed arithmetic workload must admit as total").into());
        }
        black_box(admitted.digest());
    }
    let preparation_ns_total = prepare_start.elapsed().as_nanos();

    let admitted = admit_core(source, &env)?;
    let inputs = ValidatedInputs::new(&admitted, Vec::new(), BTreeMap::new())?;
    let first = eval(&admitted, &inputs)?;
    if first.exit != EvalExit::Value(norn_core::Value::Int(0)) {
        return Err(invalid("typed arithmetic workload returned an unexpected value").into());
    }
    let eval_start = Instant::now();
    let mut fuel_used = 0_u64;
    for _ in 0..EVALUATIONS {
        let report = eval(&admitted, &inputs)?;
        if report.exit != EvalExit::Value(norn_core::Value::Int(0)) {
            return Err(
                invalid("hot typed arithmetic workload returned an unexpected value").into(),
            );
        }
        fuel_used = report.fuel_used;
        black_box(report);
    }
    let evaluation_ns_total = eval_start.elapsed().as_nanos();
    let operations = u64::from(PAIRS)
        .checked_mul(2)
        .ok_or_else(|| invalid("operation count overflow"))?;

    let rule_env = CoreEnv {
        aliases: BTreeMap::from([("account".to_owned(), ReadSource::Snapshot)]),
        budget: 1_000,
    };
    let rule_source = simple_rule();
    let rule_admit_start = Instant::now();
    let rule = admit_core(rule_source, &rule_env)?;
    let rule_prepare_ns = rule_admit_start.elapsed().as_nanos();
    if rule.totality() != Totality::Total {
        return Err(invalid("simple rule workload must admit as total").into());
    }
    let path = ReadPath {
        alias: "account".to_owned(),
        hops: Vec::new(),
        property: norn_ir::PropertyId("balance".to_owned()),
    };
    let rule_inputs = ValidatedInputs::new(
        &rule,
        Vec::new(),
        BTreeMap::from([(path, norn_core::Value::Int(1))]),
    )?;
    let rule_first = eval(&rule, &rule_inputs)?;
    if rule_first.exit != EvalExit::Value(norn_core::Value::Bool(true)) {
        return Err(invalid("simple rule workload returned an unexpected value").into());
    }
    let rule_start = Instant::now();
    for _ in 0..RULE_EVALUATIONS {
        let report = eval(&rule, &rule_inputs)?;
        if report.exit != EvalExit::Value(norn_core::Value::Bool(true)) {
            return Err(invalid("simple rule evaluation returned an unexpected value").into());
        }
        black_box(report);
    }
    let rule_ns_total = rule_start.elapsed().as_nanos();

    let prep_ns_per_admission = preparation_ns_total
        .checked_div(u128::from(ADMISSIONS))
        .ok_or_else(|| invalid("admission sample count must be nonzero"))?;
    let evaluation_ns_per_call = evaluation_ns_total
        .checked_div(u128::from(EVALUATIONS))
        .ok_or_else(|| invalid("evaluation sample count must be nonzero"))?;
    let evaluation_ns_per_op = evaluation_ns_total
        .checked_div(
            u128::from(EVALUATIONS)
                .checked_mul(u128::from(operations))
                .ok_or_else(|| invalid("operation count overflow"))?,
        )
        .ok_or_else(|| invalid("evaluation operation count must be nonzero"))?;
    let evaluation_calls_per_second = u128::from(EVALUATIONS)
        .checked_mul(1_000_000_000_u128)
        .ok_or_else(|| invalid("evaluation rate numerator overflow"))?
        .checked_div(evaluation_ns_total.max(1))
        .ok_or_else(|| invalid("evaluation duration must be nonzero"))?;
    let rule_ns_per_call = rule_ns_total
        .checked_div(u128::from(RULE_EVALUATIONS))
        .ok_or_else(|| invalid("rule evaluation sample count must be nonzero"))?;
    let rule_evaluations_per_second = u128::from(RULE_EVALUATIONS)
        .checked_mul(1_000_000_000_u128)
        .ok_or_else(|| invalid("rule rate numerator overflow"))?
        .checked_div(rule_ns_total.max(1))
        .ok_or_else(|| invalid("rule duration must be nonzero"))?;
    let metrics = serde_json::json!({
        "benchmark": "norn-core-typed-arithmetic-v1",
        "workload_pairs": PAIRS,
        "ops_per_evaluation": operations,
        "let_count": admitted.program().body.lets.len(),
        "admissions": ADMISSIONS,
        "preparation_ns_per_admission": prep_ns_per_admission,
        "evaluations": EVALUATIONS,
        "evaluation_ns_per_call": evaluation_ns_per_call,
        "evaluation_ns_per_op": evaluation_ns_per_op,
        "evaluation_calls_per_second": evaluation_calls_per_second,
        "fuel_per_evaluation": fuel_used,
        "elapsed_evaluation_ns": evaluation_ns_total,
        "simple_rule_admission_ns": rule_prepare_ns,
        "simple_rule_evaluations": RULE_EVALUATIONS,
        "simple_rule_ns_per_call": rule_ns_per_call,
        "simple_rule_evaluations_per_second": rule_evaluations_per_second,
        "simple_rule_elapsed_ns": rule_ns_total,
    });
    let mut stdout = io::stdout().lock();
    stdout.write_all(&serde_json::to_vec(&metrics)?)?;
    stdout.write_all(b"\n")?;
    Ok(())
}
