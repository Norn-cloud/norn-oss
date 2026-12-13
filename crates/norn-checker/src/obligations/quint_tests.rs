//! Declaration lowering correspondence, not solver evidence.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unnecessary_literal_unwrap,
    reason = "bounded test fixtures"
)]
use super::explicit::expr::{self as explicit_expr, Type as ExprType, Val as ExprVal};
use norn_core::{
    AdmittedCore, CoreEnv, Dec, EvalExit, ValidatedInputs, Value as CoreValue, admit_core, eval,
};
use norn_ir::v2::core::{BinOp, CoreProgram, Let, Literal, Op, ReadSource, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
const WIDE2: &str = "792281625142643375935439503.35";
fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("typed test fixture")
}
fn dec_ty(scale: u8, lo: &str, hi: &str) -> CoreType {
    from_json(json!({"kind": "decimal", "scale": scale, "lo": lo, "hi": hi}))
}
fn d2(wide: bool) -> CoreType {
    let hi = if wide { WIDE2 } else { "1000.00" };
    dec_ty(2, &format!("-{hi}"), hi)
}
struct CoreBuilder(Vec<Let>);
impl CoreBuilder {
    fn bind(&mut self, ty: CoreType, op: Op) -> ValueId {
        let id = ValueId::from_raw(u32::try_from(self.0.len()).expect("core id"));
        self.0.push(Let { id, ty, op });
        id
    }
    fn op(&mut self, ty: CoreType, op: Value) -> ValueId {
        self.bind(ty, from_json(op))
    }
    fn read(&mut self, alias: &str, property: &str, ty: CoreType) -> ValueId {
        let path = json!({"alias": alias, "property": property});
        self.op(ty, json!({"kind": "read", "path": path}))
    }
    fn amount_remaining(&mut self, alias: &str, ty: &CoreType) -> (ValueId, ValueId) {
        let amount = self.read(alias, "amount", ty.clone());
        (amount, self.read(alias, "remaining", ty.clone()))
    }
    fn dec(&mut self, text: &str, ty: CoreType) -> ValueId {
        let value = json!({"kind": "decimal", "value": text});
        self.op(ty, json!({"kind": "const", "value": value}))
    }
    fn bin(&mut self, fun: BinOp, lhs: ValueId, rhs: ValueId, ty: CoreType) -> ValueId {
        self.bind(ty, Op::Bin { fun, lhs, rhs })
    }
}
fn core_prog(build: impl FnOnce(&mut CoreBuilder) -> ValueId) -> CoreProgram {
    let mut builder = CoreBuilder(Vec::new());
    let result = build(&mut builder);
    from_json(json!({"params": [], "body": {"lets": builder.0, "result": result}}))
}
fn admit_program(program: &CoreProgram, alias: &str, source: ReadSource) -> AdmittedCore {
    let (aliases, budget) = (BTreeMap::from([(alias.to_owned(), source)]), 10_000);
    admit_core(program.clone(), &CoreEnv { aliases, budget }).expect("admitted Core program")
}
fn eval_admitted(admitted: &AdmittedCore, alias: &str, values: &[(&str, CoreValue)]) -> CoreValue {
    let mut reads = BTreeMap::new();
    for path in admitted.read_types().keys() {
        assert!(path.alias == alias && path.hops.is_empty(), "{path:?}");
        let bound = values.iter().find(|(name, _)| *name == path.property.0);
        reads.insert(path.clone(), bound.expect("bound Core read").1.clone());
    }
    let inputs = ValidatedInputs::new(admitted, Vec::new(), reads).expect("validated inputs");
    let exit = eval(admitted, &inputs).expect("Core evaluation").exit;
    let EvalExit::Value(value) = exit else {
        return Option::None.expect("Core exited without value");
    };
    value
}
fn eval_lowered(source: &str, values: &[(&str, i128)], expected: ExprType) -> ExprVal {
    let mut symbols = BTreeMap::new();
    for (index, (name, _)) in values.iter().enumerate() {
        symbols.insert((*name).to_owned(), index);
    }
    let env: Vec<i128> = values.iter().map(|(_, value)| *value).collect();
    let node = explicit_expr::compile(source, &symbols, expected).expect("compiled lowering");
    explicit_expr::eval(&node, &env).expect("lowered evaluation")
}
fn lowered_int(source: &str, values: &[(&str, i128)]) -> i128 {
    let ExprVal::Int(value) = eval_lowered(source, values, ExprType::Int) else {
        return Option::None.expect("lowered Int");
    };
    value
}

#[test]
fn exact_decimal_lowering_agrees_with_native_arithmetic() {
    crate::hegel(32, |tc| {
        let a = tc.draw(gs::integers::<i64>().min_value(0).max_value(99i64));
        let b = tc.draw(gs::integers::<i64>().min_value(0).max_value(99i64));

        let fields = BTreeMap::from([
            ("amount".into(), "a".into()),
            ("remaining".into(), "b".into()),
        ]);
        let amount = CoreValue::Dec(Dec::parse(&format!("0.{a:02}")).expect("decimal"));
        let remaining = CoreValue::Dec(Dec::parse(&format!("0.{b:02}")).expect("decimal"));
        for (alias, kind) in [("input", ReadSource::Input), ("self", ReadSource::Snapshot)] {
            let program = core_prog(|cb| {
                let (amt, rem) = cb.amount_remaining(alias, &d2(false));
                let diff = cb.bin(BinOp::Sub, amt, rem, d2(true));
                let offset = cb.dec("0.250", d2(false));
                cb.bin(BinOp::Add, diff, offset, d2(true))
            });
            let lowered = super::finite::expression(&program, &fields, 2, alias).expect("lower");
            let admitted = admit_program(&program, alias, kind);
            let native = eval_admitted(
                &admitted,
                alias,
                &[("amount", amount.clone()), ("remaining", remaining.clone())],
            );
            let scaled = lowered_int(&lowered, &[("a", i128::from(a)), ("b", i128::from(b))]);
            assert_eq!(
                native,
                CoreValue::Dec(Dec::new(scaled, 2).expect("scaled dec"))
            );
        }
    });
}

#[test]
fn affine_projection_agrees_with_native_expression() {
    crate::hegel(32, |tc| {
        let x = tc.draw(gs::integers::<i64>().min_value(-1000).max_value(999i64));
        let y = tc.draw(gs::integers::<i64>().min_value(-1000).max_value(999i64));
        let c = tc.draw(gs::integers::<i64>().min_value(0).max_value(999i64));

        let source = format!("-(x - y) + x - (y + {c}) + x");
        let affine = super::transition::affine(&source, &BTreeSet::from(["x".into(), "y".into()]))
            .expect("affine");
        let result = [("x", x), ("y", y)]
            .into_iter()
            .try_fold(affine.constant, |sum, (symbol, value)| {
                sum.checked_add(
                    affine
                        .coefficients
                        .get(symbol)
                        .copied()
                        .unwrap_or(0)
                        .checked_mul(i128::from(value))?,
                )
            })
            .expect("bounded evaluation");
        let int_read = CoreType::Int(IntRange {
            lo: -10_000,
            hi: 10_000,
        });
        let int_wide = CoreType::Int(IntRange {
            lo: -100_000,
            hi: 100_000,
        });
        let program = core_prog(|cb| {
            let (vx, vy) = (
                cb.read("self", "x", int_read.clone()),
                cb.read("self", "y", int_read),
            );
            let vc = cb.bind(
                CoreType::Int(IntRange { lo: c, hi: c }),
                Op::Const {
                    value: Literal::Int(c),
                },
            );
            let diff_xy = cb.bin(BinOp::Sub, vx, vy, int_wide.clone());
            let neg_diff = cb.bind(
                int_wide.clone(),
                Op::Un {
                    fun: UnOp::Neg,
                    arg: diff_xy,
                },
            );
            let plus_x1 = cb.bin(BinOp::Add, neg_diff, vx, int_wide.clone());
            let y_plus_c = cb.bin(BinOp::Add, vy, vc, int_wide.clone());
            let minus_yc = cb.bin(BinOp::Sub, plus_x1, y_plus_c, int_wide.clone());
            cb.bin(BinOp::Add, minus_yc, vx, int_wide)
        });
        let admitted = admit_program(&program, "self", ReadSource::Snapshot);
        let native = eval_admitted(
            &admitted,
            "self",
            &[("x", CoreValue::Int(x)), ("y", CoreValue::Int(y))],
        );
        assert_eq!(
            native,
            CoreValue::Int(i64::try_from(result).expect("bounded i64"))
        );
    });
}
