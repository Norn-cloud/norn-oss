//! Table-driven edge cases: month-end arithmetic, overflow, `MIN / -1`, zero
//! and narrowed divisors, rounding, 96-bit decimals, options, fuel caps,
//! admission refusals and footprints.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::lower_core::lower_core;
use norn_core::{
    AdmittedCore, ContractError, CoreEnv, Date, Dec, ErrorCode, EvalExit, MAX_MANTISSA,
    SettingVersion, Settings, Totality, ValidatedInputs, Value, add_months, admit_core, eval,
};
use norn_ir::LinkId;
use norn_ir::Rounding;
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, DateOverflowMode, Let, Literal, Op, ReadSource, TrapKind, TrapSite,
    UnOp,
};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, TableId};
use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
use norn_ir::v2::row::{RowArithmetic, RowExpr};
use norn_ir::v2::ty::{CoreType, IntRange};

use crate::programs::{bind, dec, int, opt, path, v};

fn program(params: &[CoreType], lets: Vec<Let>, result: u32) -> CoreProgram {
    let mut ids = IdxVec::new();
    for (index, ty) in params.iter().enumerate() {
        ids.push(norn_ir::v2::core::Param {
            name: format!("p{index}"),
            ty: ty.clone(),
        })
        .unwrap();
    }
    CoreProgram {
        params: ids,
        tables: IdxVec::new(),
        body: Block {
            lets,
            result: v(result),
        },
    }
}

pub(crate) fn env(budget: u64) -> CoreEnv {
    CoreEnv {
        aliases: BTreeMap::from([("row".to_owned(), ReadSource::Snapshot)]),
        budget,
    }
}

#[test]
fn nullable_row_reads_wrap_present_values_once() {
    let key = path("row", &[], "active");
    let ty = opt(CoreType::Bool);
    let read = Op::Read { path: key.clone() };
    let p = program(&[], vec![bind(0, ty.clone(), read)], 0);
    let core = admit_core(p, &env(100)).unwrap();
    for raw in ["null", "true", "false"] {
        let field = norn_ir::RuntimeValue::from_json_text(raw).unwrap();
        let value = norn_core::persisted::core(&ty, &field).unwrap();
        let entry = value.clone().into_snapshot_read().map(|v| (key.clone(), v));
        let reads = entry.into_iter().collect();
        let inputs = ValidatedInputs::new(&core, vec![], reads).unwrap();
        assert_eq!(eval(&core, &inputs).unwrap().exit, EvalExit::Value(value));
    }
}

fn param(id: u32, index: u32, ty: CoreType) -> Let {
    let param = ParamId::from_raw(index);
    bind(id, ty, Op::Param { param })
}

fn konst(id: u32, ty: CoreType, value: Literal) -> Let {
    bind(id, ty, Op::Const { value })
}

fn run(core: &AdmittedCore, params: Vec<Value>) -> EvalExit {
    let inputs = ValidatedInputs::new(core, params, BTreeMap::new()).unwrap();
    eval(core, &inputs).unwrap().exit
}

fn kinds(core: &AdmittedCore) -> BTreeSet<TrapKind> {
    core.report().traps.iter().map(|site| site.kind).collect()
}

fn date(text: &str) -> Date {
    Date::parse(text).unwrap()
}

#[test]
#[rustfmt::skip]
fn month_arithmetic_clamps_or_rejects_month_ends() {
    use DateOverflowMode::{Clamp, Reject};
    let table = [
        ("2024-01-31", 1, Clamp, Some("2024-02-29")), ("2023-01-31", 1, Clamp, Some("2023-02-28")),
        ("2024-01-31", 1, Reject, None), ("2024-01-29", 1, Reject, Some("2024-02-29")),
        ("2024-03-31", -1, Clamp, Some("2024-02-29")), ("2024-01-31", 13, Clamp, Some("2025-02-28")),
        ("2024-05-31", 1, Reject, None), ("2024-01-15", -13, Reject, Some("2022-12-15")),
        ("9999-12-01", 1, Clamp, None), ("0001-01-31", -1, Clamp, None),
        ("2024-01-31", i64::MAX, Clamp, None),
    ];
    for (start, months, mode, want) in table {
        let got = add_months(date(start), months, mode).ok();
        assert_eq!(got, want.map(date), "{start} + {months} ({mode:?})");
    }
    for (mode, trap) in [(Clamp, false), (Reject, true)] {
        let lets = vec![konst(0, CoreType::Date, Literal::Date("2024-01-31".into())), konst(1, int(1, 1), Literal::Int(1)),
            bind(2, CoreType::Date, Op::DateAddMonths { date: v(0), months: v(1), mode })];
        let core = admit_core(program(&[], lets, 2), &env(100)).unwrap();
        assert_eq!(kinds(&core).contains(&TrapKind::DateOverflow), trap);
        let want = if trap { EvalExit::Trap(TrapSite { at: v(2), kind: TrapKind::DateOverflow }) } else { EvalExit::Value(Value::Date(date("2024-02-29"))) };
        assert_eq!(run(&core, vec![]), want);
    }
}

#[test]
#[rustfmt::skip]
fn settings_read_the_one_version_active_on_their_date() {
    let read = |ty, as_of| bind(1, ty, Op::ReadSetting { key: "limit".into(), as_of });
    let at = konst(0, CoreType::Date, Literal::Date("2026-06-01".into()));
    let strict = admit_core(program(&[], vec![at.clone(), read(int(0, 99), Some(v(0)))], 1), &env(100)).unwrap();
    let loose = admit_core(program(&[], vec![at, read(opt(int(0, 99)), None)], 1), &env(100)).unwrap();
    assert_eq!((kinds(&strict), kinds(&loose)), (BTreeSet::from([TrapKind::SettingMissing]), BTreeSet::new()));
    let ver = |from: &str, to: Option<&str>, n| SettingVersion { from: date(from), to: to.map(date), value: Value::Int(n) };
    let exit = |core: &AdmittedCore, versions| {
        let settings = Settings { today: date("2027-02-01"), versions: BTreeMap::from([("limit".to_owned(), versions)]) };
        let inputs = ValidatedInputs::new(core, vec![], BTreeMap::new()).unwrap().with_settings(core, settings)?;
        Ok::<_, ContractError>(eval(core, &inputs).unwrap().exit)
    };
    let (missing, dated) = (TrapSite { at: v(1), kind: TrapKind::SettingMissing }, vec![ver("2026-01-01", Some("2027-01-01"), 7), ver("2027-01-01", None, 9)]);
    let cases = [
        (&strict, dated.clone(), Ok(EvalExit::Value(Value::Int(7)))),
        (&loose, dated, Ok(EvalExit::Value(Value::Some(Box::new(Value::Int(9)))))),
        (&strict, vec![ver("2027-01-01", None, 9)], Ok(EvalExit::Trap(missing))),
        (&loose, vec![], Ok(EvalExit::Value(Value::None))),
        (&strict, vec![ver("2026-01-01", None, 1), ver("2026-05-01", Some("2026-07-01"), 2)], Err(ContractError::SettingOverlap("limit".into()))),
        (&strict, vec![ver("2026-01-01", None, 100)], Err(ContractError::SettingValue("limit".into()))),
    ];
    for (core, versions, want) in cases { assert_eq!(exit(core, versions), want); }
}

fn pair(lhs: CoreType, rhs: CoreType, out: CoreType, op: Op, budget: u64) -> AdmittedCore {
    let inputs = [lhs.clone(), rhs.clone()];
    let body = vec![param(0, 0, lhs), param(1, 1, rhs), bind(2, out, op)];
    admit_core(program(&inputs, body, 2), &env(budget)).unwrap()
}

fn operands(fun: BinOp) -> Op {
    Op::Bin {
        fun,
        lhs: v(0),
        rhs: v(1),
    }
}

fn binary(lhs: CoreType, rhs: CoreType, out: CoreType, fun: BinOp) -> AdmittedCore {
    pair(lhs, rhs, out, operands(fun), 1000)
}

#[test]
fn checked_arithmetic_traps_where_the_analysis_says() {
    let wide = int(i64::MIN, i64::MAX);
    for fun in [BinOp::Add, BinOp::Mul] {
        for (lo, hi) in [(-5, 5), (0, 10), (i64::MIN, i64::MAX)] {
            let core = binary(int(lo, hi), int(lo, hi), wide.clone(), fun);
            let domain = [lo, hi, 0, 1, 2, 3, 4];
            let mut overflow = false;
            for x in domain {
                for y in domain {
                    let expected = if fun == BinOp::Add {
                        x.checked_add(y)
                    } else {
                        x.checked_mul(y)
                    };
                    let exit = run(&core, vec![Value::Int(x), Value::Int(y)]);
                    if let Some(value) = expected {
                        assert_eq!(exit, EvalExit::Value(Value::Int(value)));
                    } else {
                        overflow = true;
                        assert!(
                            matches!(exit,EvalExit::Trap(site) if site.kind==TrapKind::Overflow)
                        );
                    }
                }
            }
            assert_eq!(kinds(&core).contains(&TrapKind::Overflow), overflow);
        }
    }
    let big = dec(
        0,
        "-79228162514264337593543950335",
        "79228162514264337593543950335",
        None,
    );
    let core = binary(big.clone(), int(1, 1), big, BinOp::Add);
    assert!(kinds(&core).contains(&TrapKind::Overflow));
    let top = Value::Dec(Dec::new(MAX_MANTISSA, 0).unwrap());
    assert!(
        matches!(run(&core, vec![top, Value::Int(1)]), EvalExit::Trap(site) if site.kind == TrapKind::Overflow)
    );
}

fn division(
    num: CoreType,
    den: CoreType,
    out: CoreType,
    rounding: Rounding,
    scale: u8,
) -> AdmittedCore {
    let op = Op::Div {
        num: v(0),
        den: v(1),
        rounding,
        scale,
    };
    pair(num, den, out, op, 1000)
}

#[test]
fn division_rounds_explicitly_and_traps_on_min_over_minus_one_and_zero() {
    let wide = int(i64::MIN, i64::MAX);
    let core = division(
        int(i64::MIN, i64::MIN),
        int(-1, -1),
        wide.clone(),
        Rounding::TowardZero,
        0,
    );
    assert!(kinds(&core).contains(&TrapKind::Overflow));
    let exit = run(&core, vec![Value::Int(i64::MIN), Value::Int(-1)]);
    assert!(matches!(exit, EvalExit::Trap(site) if site.kind == TrapKind::Overflow));

    let core = division(int(-9, 9), int(-2, 2), wide.clone(), Rounding::Floor, 0);
    assert!(kinds(&core).contains(&TrapKind::DivByZero));
    let exit = run(&core, vec![Value::Int(1), Value::Int(0)]);
    assert!(matches!(exit, EvalExit::Trap(site) if site.kind == TrapKind::DivByZero));

    for rounding in [
        Rounding::HalfEven,
        Rounding::HalfAwayFromZero,
        Rounding::Floor,
        Rounding::TowardZero,
        Rounding::Refuse,
    ] {
        let core = division(int(-99, 99), int(2, 2), wide.clone(), rounding, 0);
        assert!(!kinds(&core).contains(&TrapKind::DivByZero));
        assert_eq!(
            kinds(&core).contains(&TrapKind::RoundingRequired),
            rounding == Rounding::Refuse
        );
        for n in -99_i64..=99 {
            let exit = run(&core, vec![Value::Int(n), Value::Int(2)]);
            let q = n / 2;
            let expected = match rounding {
                Rounding::Refuse if n % 2 != 0 => {
                    assert!(
                        matches!(exit,EvalExit::Trap(site) if site.kind==TrapKind::RoundingRequired)
                    );
                    continue;
                }
                Rounding::Floor => n.div_euclid(2),
                Rounding::HalfAwayFromZero => q + n % 2,
                Rounding::HalfEven if q % 2 != 0 => q + n % 2,
                _ => q,
            };
            assert_eq!(exit, EvalExit::Value(Value::Int(expected)));
        }
    }
    let third = dec(2, "-100.00", "100.00", None);
    let core = division(int(1, 1), int(3, 3), third, Rounding::HalfEven, 2);
    assert_eq!(core.totality(), Totality::Total);
    assert_eq!(
        run(&core, vec![Value::Int(1), Value::Int(3)]),
        EvalExit::Value(Value::Dec(Dec::parse("0.33").unwrap()))
    );
}

#[test]
fn branch_conditions_narrow_divisors() {
    let guarded = |fun: BinOp| {
        program(
            &[int(-5, 5)],
            vec![
                param(0, 0, int(-5, 5)),
                konst(1, int(0, 0), Literal::Int(0)),
                bind(2, CoreType::Bool, operands(fun)),
                bind(
                    3,
                    int(-10, 10),
                    Op::If {
                        cond: v(2),
                        then: Block {
                            lets: vec![bind(
                                4,
                                int(-10, 10),
                                Op::Div {
                                    num: v(0),
                                    den: v(0),
                                    rounding: Rounding::Refuse,
                                    scale: 0,
                                },
                            )],
                            result: v(4),
                        },
                        otherwise: Block {
                            lets: vec![konst(5, int(-10, 10), Literal::Int(0))],
                            result: v(5),
                        },
                    },
                ),
            ],
            3,
        )
    };
    for (fun, zero_possible) in [
        (BinOp::Gt, false),
        (BinOp::Lt, false),
        (BinOp::Ne, true),
        (BinOp::Ge, true),
    ] {
        let core = admit_core(guarded(fun), &env(1000)).unwrap();
        assert_eq!(
            kinds(&core).contains(&TrapKind::DivByZero),
            zero_possible,
            "{fun:?}"
        );
    }
}

#[test]
fn is_some_guards_narrow_options() {
    let unwrap = |guard: bool| {
        let get = bind(2, int(0, 9), Op::Unwrap { value: v(0) });
        let lets = if guard {
            vec![
                param(0, 0, opt(int(0, 9))),
                bind(
                    1,
                    CoreType::Bool,
                    Op::Un {
                        fun: UnOp::IsSome,
                        arg: v(0),
                    },
                ),
                bind(
                    3,
                    int(0, 9),
                    Op::If {
                        cond: v(1),
                        then: Block {
                            lets: vec![get],
                            result: v(2),
                        },
                        otherwise: Block {
                            lets: vec![konst(4, int(0, 9), Literal::Int(0))],
                            result: v(4),
                        },
                    },
                ),
            ]
        } else {
            vec![param(0, 0, opt(int(0, 9))), get]
        };
        admit_core(
            program(&[opt(int(0, 9))], lets, if guard { 3 } else { 2 }),
            &env(1000),
        )
        .unwrap()
    };
    for guard in [true, false] {
        let core = unwrap(guard);
        for n in 0..=9 {
            assert_eq!(
                run(&core, vec![Value::Some(Box::new(Value::Int(n)))]),
                EvalExit::Value(Value::Int(n))
            );
        }
        if guard {
            assert_eq!(core.totality(), Totality::Total);
            assert_eq!(
                run(&core, vec![Value::None]),
                EvalExit::Value(Value::Int(0))
            );
        } else {
            assert!(kinds(&core).contains(&TrapKind::UnwrapNone));
            assert!(
                matches!(run(&core, vec![Value::None]), EvalExit::Trap(site) if site.kind == TrapKind::UnwrapNone)
            );
        }
    }
}

#[test]
fn text_add_checks_utf8_bounds_and_charges_for_output() {
    let text = |max_bytes| CoreType::Text { max_bytes };
    let literal = |s: &str| Box::new(RowExpr::Text(s.to_owned()));
    let expr = RowExpr::Arithmetic(RowArithmetic::Add, literal("norn"), literal("core"));
    let lowered = lower_core(&expr, "row", &BTreeMap::new()).unwrap();
    assert_eq!(lowered.output, text(8));
    let core = admit_core(lowered.program, &env(100)).unwrap();
    let joined = |s: &str| EvalExit::Value(Value::Text(s.to_owned()));
    assert_eq!(core.totality(), Totality::Total);
    assert_eq!(run(&core, vec![]), joined("norncore"));

    let concat = |a, b, c| pair(text(a), text(b), text(c), operands(BinOp::Add), 100_000);
    let wide = concat(600_000, 600_000, 2_000_000);
    assert!(wide.report().cost_bound > concat(64, 64, 128).report().cost_bound);
    let trap = EvalExit::Trap(TrapSite {
        at: v(2),
        kind: TrapKind::TextTooLong,
    });
    for (core, lhs, rhs, expected) in [
        (concat(4, 2, 6), "🙂".into(), "é".into(), joined("🙂é")),
        (concat(4, 1, 4), "🙂".into(), "a".into(), trap.clone()),
        (wide, "a".repeat(600_000), "b".repeat(600_000), trap),
    ] {
        let args = vec![Value::Text(lhs), Value::Text(rhs)];
        let inputs = ValidatedInputs::new(&core, args, BTreeMap::new()).unwrap();
        let report = eval(&core, &inputs).unwrap();
        if matches!(expected, EvalExit::Trap(_)) {
            assert!(
                matches!(core.totality(), Totality::Fallible {ref kinds, over_budget: false} if kinds.contains(&TrapKind::TextTooLong))
            );
        } else {
            assert_eq!(core.totality(), Totality::Total);
        }
        assert_eq!(report.exit, expected);
        assert!(report.fuel_used <= core.report().cost_bound);
    }
}

#[rustfmt::skip]
#[test]
fn fold_fuel_is_bounded_by_list_length_and_budget() {
    let list = |max_len| CoreType::List { elem: Box::new(int(0, 1)), max_len };
    let fold = |max_len| program(&[list(max_len)], vec![
        param(0, 0, list(max_len)), konst(1, int(0, 0), Literal::Int(0)),
        bind(4, int(0, 1_000_000), Op::Fold { list: v(0), init: v(1), acc: v(2), elem: v(3), step: Block { lets: vec![bind(5, int(0, 1_000_000), Op::Bin { fun: BinOp::Max, lhs: v(2), rhs: v(3) })], result: v(5) } }),
    ], 4);
    for (max_len, len, expect_total, expect_valid) in [(10_u32, 10_usize, true, true), (10, 11, true, false), (100_000, 1000, false, true)] {
        let core = admit_core(fold(max_len), &env(1000)).unwrap();
        if expect_total {
            assert_eq!(core.totality(), Totality::Total);
        } else {
            assert!(matches!(
                core.totality(),
                Totality::Fallible {
                    over_budget: true,
                    ..
                }
            ));
        }
        let items = vec![Value::Int(1); len];
        let inputs = ValidatedInputs::new(&core, vec![Value::List(items)], BTreeMap::new());
        if !expect_valid {
            assert!(inputs.is_err());
            continue;
        }
        let report = eval(&core, &inputs.unwrap()).unwrap();
        if expect_total {
            assert_eq!(report.exit, EvalExit::Value(Value::Int(1)));
            assert!(report.fuel_used <= core.report().cost_bound);
        } else {
            assert_eq!(report.exit, EvalExit::OutOfFuel);
        }
    }
}

fn table(policy: HitPolicyV3, ranges: &[(i64, i64)]) -> MatchTable {
    let mut arms = IdxVec::new();
    for (index, (lo, hi)) in ranges.iter().enumerate() {
        let id = 100 + index as u32;
        arms.push(Arm {
            pats: vec![Pat::IntRange(IntRange { lo: *lo, hi: *hi })],
            guard: None,
            body: Block {
                lets: vec![konst(id, int(0, 9), Literal::Int(index as i64))],
                result: v(id),
            },
        })
        .unwrap();
    }
    MatchTable {
        hit_policy: policy,
        columns: vec![int(i64::MIN, i64::MAX)],
        arms,
    }
}

fn with_table(table: MatchTable, uses: u32) -> CoreProgram {
    let mut lets = vec![param(0, 0, int(-5, 5))];
    for use_ in 1..=uses {
        lets.push(bind(
            use_,
            int(0, 9),
            Op::Match {
                table: TableId::from_raw(0),
                scrutinees: vec![v(0)],
            },
        ));
    }
    let mut out = program(&[int(-5, 5)], lets, uses);
    out.tables.push(table).unwrap();
    out
}

#[test]
fn admission_refuses_ill_formed_programs() {
    let ill = [
        (
            program(
                &[],
                vec![bind(
                    0,
                    int(0, 9),
                    Op::Un {
                        fun: UnOp::Neg,
                        arg: v(7),
                    },
                )],
                0,
            ),
            ErrorCode::Unbound,
        ),
        (
            program(
                &[],
                vec![
                    konst(0, int(0, 9), Literal::Int(1)),
                    konst(0, int(0, 9), Literal::Int(2)),
                ],
                0,
            ),
            ErrorCode::Redefined,
        ),
        (
            program(&[], vec![param(0, 3, int(0, 9))], 0),
            ErrorCode::UnknownParam,
        ),
        (
            program(&[], vec![konst(0, CoreType::Bool, Literal::Int(1))], 0),
            ErrorCode::Type,
        ),
        (
            program(&[], vec![konst(0, int(9, 0), Literal::Int(1))], 0),
            ErrorCode::Schema,
        ),
        (
            with_table(table(HitPolicyV3::First, &[(i64::MIN, i64::MAX)]), 2),
            ErrorCode::TableReused,
        ),
        (
            with_table(table(HitPolicyV3::Unique, &[(-5, 0), (0, 5)]), 1),
            ErrorCode::Overlap,
        ),
    ];
    for (program, code) in ill {
        assert_eq!(admit_core(program, &env(1000)).unwrap_err().code, code);
    }
    let covered = admit_core(
        with_table(table(HitPolicyV3::Unique, &[(-5, 0), (1, 5)]), 1),
        &env(1000),
    )
    .unwrap();
    assert_eq!(covered.totality(), Totality::Total);
    let gap = admit_core(
        with_table(table(HitPolicyV3::First, &[(-5, 0), (2, 5)]), 1),
        &env(1000),
    )
    .unwrap();
    assert!(kinds(&gap).contains(&TrapKind::OutOfRange));
    assert!(
        matches!(run(&gap, vec![Value::Int(1)]), EvalExit::Trap(site) if site.kind == TrapKind::OutOfRange)
    );
}

#[test]
fn footprints_fail_closed_on_undeclared_aliases_and_track_hops() {
    let owner = path("row", &["owner", "account"], "credit");
    let ghost = path("ghost", &["a"], "x");
    let flag = path("row", &[], "flag");
    let read = |path| Op::Read { path };
    let then = Block {
        lets: vec![
            bind(2, opt(int(0, 9)), read(owner.clone())),
            bind(3, int(0, 9), Op::Unwrap { value: v(2) }),
        ],
        result: v(3),
    };
    let otherwise = Block {
        lets: vec![bind(4, int(0, 9), read(ghost.clone()))],
        result: v(4),
    };
    let branch = Op::If {
        cond: v(0),
        then,
        otherwise,
    };
    let exists = Op::Exists { path: flag.clone() };
    let body = vec![bind(0, CoreType::Bool, exists), bind(1, int(0, 9), branch)];
    let core = admit_core(program(&[], body, 1), &env(1000)).unwrap();
    let footprints = core.footprints();
    assert_eq!(footprints.prefetch, footprints.output);
    let output = &footprints.output;
    assert_eq!(output.whole_aliases, BTreeSet::from(["ghost".to_owned()]));
    let snapshot = &output.by_source[&ReadSource::Snapshot];
    assert_eq!(snapshot.reads, BTreeSet::from([owner.clone()]));
    assert_eq!(snapshot.exists, BTreeSet::from([flag.clone()]));
    let hop = |alias: &str, hops: &[&str]| {
        (
            alias.to_owned(),
            hops.iter().map(|h| LinkId((*h).into())).collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        output.link_hops,
        BTreeSet::from([
            hop("row", &["owner"]),
            hop("row", &["owner", "account"]),
            hop("ghost", &["a"])
        ])
    );
    for (reads, expect_ok) in [
        (
            BTreeMap::from([(flag, Value::Bool(true)), (ghost.clone(), Value::Int(4))]),
            true,
        ),
        (
            BTreeMap::from([
                (path("row", &[], "other"), Value::Int(1)),
                (ghost, Value::Int(1)),
            ]),
            false,
        ),
    ] {
        let inputs = ValidatedInputs::new(&core, vec![], reads);
        assert_eq!(inputs.is_ok(), expect_ok);
        if let Ok(inputs) = inputs {
            let report = eval(&core, &inputs).unwrap();
            assert!(
                matches!(report.exit, EvalExit::Trap(site) if site.kind == TrapKind::UnwrapNone)
            );
            assert_eq!(report.executed_reads.reads, BTreeSet::from([owner.clone()]));
            assert!(footprints.prefetch.covers(&report.executed_reads));
        }
    }
}

#[rustfmt::skip]
#[test]
fn value_bound_hard_ceilings_never_admit_trapping_total_programs() {
    let text = |max_bytes| CoreType::Text { max_bytes };
    let list_ty = |max_len, bytes| CoreType::List { elem: Box::new(text(bytes)), max_len };
    let list = Op::List { items: vec![v(0), v(0), v(0), v(1)] };
    let core = pair(text(400_000), text(400_000), list_ty(4, 350_000), list, 1_000_000);
    for (len, tail, trap) in [(349_521,0,None), (349_521,1,Some(TrapKind::ListTooLong)), (350_000,350_001,Some(TrapKind::TextTooLong))] {
        let inputs = ValidatedInputs::new(&core, vec![Value::Text("x".repeat(len)), Value::Text("y".repeat(tail))], BTreeMap::new()).unwrap();
        let report = eval(&core, &inputs).unwrap();
        assert_eq!(report.fuel_used, core.report().cost_bound);
        match trap {
            Some(kind) => assert_eq!(report.exit, EvalExit::Trap(TrapSite { at: v(2), kind })),
            None => assert!(matches!(report.exit, EvalExit::Value(Value::List(items)) if items.len() == 4)),
        }
    }
    for (prog, expect_trap) in [
        (program(&[], vec![konst(0, CoreType::Text { max_bytes: 2_000_000 }, Literal::Text("x".repeat(1_100_000)))], 0), Some(TrapKind::TextTooLong)),
        (program(&[], vec![konst(0, CoreType::Text { max_bytes: 64 }, Literal::Text("ok".into()))], 0), None),
        (program(&[list_ty(20, 65_536)], vec![param(0, 0, list_ty(20, 65_536))], 0), Some(TrapKind::ListTooLong)),
        (program(&[list_ty(12_000, 20)], vec![param(0, 0, list_ty(12_000, 20))], 0), Some(TrapKind::ListTooLong)),
        (program(&[list_ty(2, 16)], vec![param(0, 0, list_ty(2, 16))], 0), None),
    ] {
        let core = admit_core(prog, &env(1000)).unwrap();
        match expect_trap {
            None => assert_eq!(core.totality(), Totality::Total),
            Some(kind) => assert!(matches!(core.totality(), Totality::Fallible { ref kinds, .. } if kinds.contains(&kind)), "got {:?}", core.totality()),
        }
    }
}
