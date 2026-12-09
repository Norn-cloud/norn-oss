//! `norn-core` typed ANF evaluation of a ranged match rule, and `norn-match`
//! decision-DAG evaluation of the same table. Every sample's result is checked
//! against the rule's closed form, so a fast wrong answer fails the run.

use std::collections::BTreeMap;
use std::time::Instant;

use norn_core::{AdmittedCore, CoreEnv, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, Param};
use norn_ir::v2::idx::{ArmId, Idx, IdxVec, ParamId, TableId, ValueId};
use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_match::Value as Scrutinee;
use norn_match::{DEFAULT_MAX_NODES, compile_match, eval_match};

use crate::report::{BenchmarkKpi, KpiError, SuiteConfig, fail};
use crate::stats::{elapsed_nanos, nanos_to_micros, u64_to_f64, usize_to_u64};

const SUITE: &str = "core_eval";
const ARMS: u32 = 16;
const ARM_WIDTH: i64 = 625;
const DOMAIN_HI: i64 = 9_999;
const DOMAIN_SIZE: usize = 10_000;
const STRIDE: usize = 7_919;
const FACTOR: i64 = 3;
const ARM_BODY_BASE: u32 = 100;
const FUEL_BUDGET: u64 = 1_000_000_000;
const FOLD_ELEM_HI: i64 = 9;
const FOLD_ELEM_MODULUS: u32 = 10;

fn int(lo: i64, hi: i64) -> CoreType {
    CoreType::Int(IntRange { lo, hi })
}

fn value(id: u32) -> ValueId {
    ValueId::from_raw(id)
}

fn bind(id: u32, ty: CoreType, op: Op) -> Let {
    Let {
        id: value(id),
        ty,
        op,
    }
}

fn env() -> CoreEnv {
    CoreEnv {
        aliases: BTreeMap::new(),
        budget: FUEL_BUDGET,
    }
}

fn overflow() -> KpiError {
    KpiError::new(SUITE, "workload arithmetic overflowed")
}

/// The rule table: `ARMS` adjacent integer ranges of `ARM_WIDTH` covering
/// `0..=DOMAIN_HI`, arm `k` yielding `k`.
fn rule_table() -> Result<MatchTable, KpiError> {
    let mut arms: IdxVec<ArmId, Arm> = IdxVec::new();
    for arm in 0..ARMS {
        let lo = i64::from(arm).checked_mul(ARM_WIDTH).ok_or_else(overflow)?;
        let hi = lo
            .checked_add(ARM_WIDTH)
            .and_then(|end| end.checked_sub(1))
            .ok_or_else(overflow)?;
        let body = ARM_BODY_BASE.saturating_add(arm);
        let yields = Op::Const {
            value: Literal::Int(i64::from(arm)),
        };
        arms.push(Arm {
            pats: vec![Pat::IntRange(IntRange { lo, hi })],
            guard: None,
            body: Block {
                lets: vec![bind(body, int(0, i64::from(ARMS)), yields)],
                result: value(body),
            },
        })
        .map_err(fail(SUITE))?;
    }
    Ok(MatchTable {
        hit_policy: HitPolicyV3::First,
        columns: vec![int(0, DOMAIN_HI)],
        arms,
    })
}

/// `x -> match(x) * FACTOR + x`.
fn rule_program(table: MatchTable) -> Result<CoreProgram, KpiError> {
    let mut params: IdxVec<ParamId, Param> = IdxVec::new();
    params
        .push(Param {
            name: "x".to_owned(),
            ty: int(0, DOMAIN_HI),
        })
        .map_err(fail(SUITE))?;
    let mut tables: IdxVec<TableId, MatchTable> = IdxVec::new();
    tables.push(table).map_err(fail(SUITE))?;
    let scaled_hi = i64::from(ARMS).saturating_mul(FACTOR);
    let matched = Op::Match {
        table: TableId::from_raw(0),
        scrutinees: vec![value(0)],
    };
    let factor = Op::Const {
        value: Literal::Int(FACTOR),
    };
    let scaled = Op::Bin {
        fun: BinOp::Mul,
        lhs: value(1),
        rhs: value(2),
    };
    let total = Op::Bin {
        fun: BinOp::Add,
        lhs: value(3),
        rhs: value(0),
    };
    let lets = vec![
        bind(
            0,
            int(0, DOMAIN_HI),
            Op::Param {
                param: ParamId::from_raw(0),
            },
        ),
        bind(1, int(0, i64::from(ARMS)), matched),
        bind(2, int(FACTOR, FACTOR), factor),
        bind(3, int(0, scaled_hi), scaled),
        bind(4, int(0, scaled_hi.saturating_add(DOMAIN_HI)), total),
    ];
    Ok(CoreProgram {
        params,
        tables,
        body: Block {
            lets,
            result: value(4),
        },
    })
}

fn scrutinee(index: usize) -> Result<i64, KpiError> {
    let spread = index.wrapping_mul(STRIDE).wrapping_rem(DOMAIN_SIZE);
    i64::try_from(spread).map_err(fail(SUITE))
}

fn expected_arm(x: i64) -> Result<i64, KpiError> {
    x.checked_div(ARM_WIDTH).ok_or_else(overflow)
}

fn expected_rule(x: i64) -> Result<i64, KpiError> {
    expected_arm(x)?
        .checked_mul(FACTOR)
        .and_then(|scaled| scaled.checked_add(x))
        .ok_or_else(overflow)
}

fn rule_eval(core: &AdmittedCore, config: &SuiteConfig) -> Result<BenchmarkKpi, KpiError> {
    let mut samples = Vec::with_capacity(config.samples);
    for index in 0..config.samples.max(1) {
        let x = scrutinee(index)?;
        let want = EvalExit::Value(Value::Int(expected_rule(x)?));
        let start = Instant::now();
        let inputs = ValidatedInputs::new(core, vec![Value::Int(x)], BTreeMap::new())
            .map_err(fail(SUITE))?;
        let report = eval(core, &inputs).map_err(fail(SUITE))?;
        samples.push(elapsed_nanos(start));
        if report.exit != want {
            let detail = format!("rule({x}) exited {:?}, want {want:?}", report.exit);
            return Err(KpiError::new(SUITE, detail));
        }
    }
    Ok(BenchmarkKpi::from_samples(
        "core_eval.rule_eval",
        "eval",
        &mut samples,
        1,
    ))
}

fn match_dag(table: &MatchTable, config: &SuiteConfig) -> Result<BenchmarkKpi, KpiError> {
    let compiled = compile_match(table, DEFAULT_MAX_NODES).map_err(fail(SUITE))?;
    let mut samples = Vec::with_capacity(config.samples);
    for index in 0..config.samples.max(1) {
        let x = scrutinee(index)?;
        let want = expected_arm(x)?;
        let start = Instant::now();
        let arm =
            eval_match(&compiled, &[Scrutinee::Int(x)], |_guarded| true).map_err(fail(SUITE))?;
        samples.push(elapsed_nanos(start));
        let got = arm.map(|arm| i64::from(arm.raw()));
        if got != Some(want) {
            let detail = format!("dag({x}) selected {got:?}, want {want}");
            return Err(KpiError::new(SUITE, detail));
        }
    }
    let nodes = u64_to_f64(usize_to_u64(compiled.node_count()));
    Ok(
        BenchmarkKpi::from_samples("core_eval.match_dag", "eval", &mut samples, 1)
            .with_metric("dag_nodes", nodes),
    )
}

/// Run the suite: admit the rule once, then time `samples` evaluations
/// through `norn-core` and through the compiled `norn-match` DAG.
///
/// # Errors
///
/// A [`KpiError`] when admission refuses, evaluation fails, or a result
/// disagrees with the rule's closed form.
pub fn run(config: &SuiteConfig) -> Result<Vec<BenchmarkKpi>, KpiError> {
    let table = rule_table()?;
    let program = rule_program(table.clone())?;
    let start = Instant::now();
    let core = admit_core(program, &env()).map_err(fail(SUITE))?;
    let admit = nanos_to_micros(elapsed_nanos(start));
    Ok(vec![
        rule_eval(&core, config)?.with_metric("admit_us", admit),
        match_dag(&table, config)?,
    ])
}

/// Admit `items -> fold(+, 0, items)` over lists of at most `max_len`
/// integers in `0..=9`.
///
/// # Errors
///
/// A [`KpiError`] when admission refuses.
pub fn fold_program(max_len: u32) -> Result<AdmittedCore, KpiError> {
    let list = CoreType::List {
        elem: Box::new(int(0, FOLD_ELEM_HI)),
        max_len,
    };
    let mut params: IdxVec<ParamId, Param> = IdxVec::new();
    params
        .push(Param {
            name: "items".to_owned(),
            ty: list.clone(),
        })
        .map_err(fail(SUITE))?;
    let step = Block {
        lets: vec![bind(
            5,
            int(i64::MIN, i64::MAX),
            Op::Bin {
                fun: BinOp::Add,
                lhs: value(3),
                rhs: value(4),
            },
        )],
        result: value(5),
    };
    let fold = Op::Fold {
        list: value(0),
        init: value(1),
        acc: value(3),
        elem: value(4),
        step,
    };
    let total_hi = i64::from(max_len).saturating_mul(FOLD_ELEM_HI);
    let lets = vec![
        bind(
            0,
            list,
            Op::Param {
                param: ParamId::from_raw(0),
            },
        ),
        bind(
            1,
            int(0, 0),
            Op::Const {
                value: Literal::Int(0),
            },
        ),
        bind(2, int(0, total_hi), fold),
    ];
    let program = CoreProgram {
        params,
        tables: IdxVec::new(),
        body: Block {
            lets,
            result: value(2),
        },
    };
    admit_core(program, &env()).map_err(fail(SUITE))
}

/// Fold a list of `len` integers through `core` from [`fold_program`],
/// returning the fuel spent and the wall time in nanoseconds.
///
/// # Errors
///
/// A [`KpiError`] when evaluation fails or the sum is wrong.
pub fn fold_eval(core: &AdmittedCore, len: u32) -> Result<(u64, u64), KpiError> {
    let elements: Vec<i64> = (0..len)
        .map(|index| i64::from(index.wrapping_rem(FOLD_ELEM_MODULUS)))
        .collect();
    let sum = elements
        .iter()
        .try_fold(0_i64, |sum, element| sum.checked_add(*element))
        .ok_or_else(overflow)?;
    let items = Value::List(elements.into_iter().map(Value::Int).collect());
    let start = Instant::now();
    let inputs = ValidatedInputs::new(core, vec![items], BTreeMap::new()).map_err(fail(SUITE))?;
    let report = eval(core, &inputs).map_err(fail(SUITE))?;
    let nanos = elapsed_nanos(start);
    if report.exit != EvalExit::Value(Value::Int(sum)) {
        let detail = format!("fold({len}) exited {:?}, want {sum}", report.exit);
        return Err(KpiError::new(SUITE, detail));
    }
    Ok((report.fuel_used, nanos))
}
